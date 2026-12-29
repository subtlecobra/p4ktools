//! A BuildingBlocks canvas flattened to the widget list `bbcanvas` gives a viewer: nested canvases expanded, the style entries of the
//! canvas and of its brand applied, and the bindings evaluated with the values given (everything else at its default).
//!
//! What the data says (CONFIRMED on the records of the ship displays): a canvas names nested canvases (`BuildingBlocks_WidgetCanvas`,
//! or a `CanvasReferenceRecord` set by a binding or a style entry); style entries are conditions on tags, widget types and the widgets
//! around, with field modifiers; a canvas lists the entries it adds per brand style; bindings write variables, component parameters
//! and tags into widget fields.
//!
//! What it does not say, so what is INFERRED here: the order the entry lists apply in (shared default, default, brand, embedded); that
//! entries act only on the widgets of their own canvas, while their conditions see the tags of the widgets around it; that a widget's
//! own `inlineStyles` apply after them; that a variable nobody gives is false / 0 / empty (and a number computed from it is not
//! written); an animation that holds its end (`fillMode` Forward) has ended; which brand style stands for a maker with several.  Widgets the game fills from code (lists,
//! runtime images, copies) are not drawn.

use crate::bbcanvas::{
    colour_of, enumerated_field, flex_json, with_limits, Rgba, TextOf, CANVAS_STRUCT_PREFIX,
    PALETTE_ORDER, PLACEHOLDER_KEY,
};
use p4k_formats::dcb::{guid_str, Dcb, Value};
use serde_json::{json, Map, Value as Json};
use std::collections::{HashMap, HashSet};

/// How many pointers of a canvas are followed when it is decoded: its widgets and operations, not what they point back to (a
/// widget's parent, an operation's widget).
const CANVAS_DEPTH: usize = 1;
/// How deep a style record, a condition or a binding node is decoded: enough for nested conditions.
const DECODE_DEPTH: usize = 16;
/// Canvases nested in canvases (and pointer chains of bindings) are followed this far.
const MAX_DEPTH: usize = 8;
const NULL_INDEX: u32 = u32::MAX;
const EMPTY_KEY: &str = "@LOC_EMPTY";
/// The text fields game code writes (their canvas holds a placeholder), by widget name, and the variable that gives the text here
/// (as [`both`] makes it). INFERRED: the names say what the game writes there.
const GAME_TEXTS: [(&str, &str); 1] = [("HeldItemName", "helditem/name")];
/// Marks a bound value as a ready text, and parts its English from its Spanish.
const LIT_MARK: char = '\u{1}';
const LANGUAGE_SEPARATOR: char = '\u{2}';
/// The brand styles given apply in this order when a context names several (`Ctx::brand`).
const BRAND_SEPARATOR: char = ',';
/// The kinds of the style kits' buttons start with this.
const BUTTON_KIND: &str = "ComponentGeneralButton";
/// The variable of a list element that gives the canvas inside it its first parameter, and that parameter.
pub(crate) const ELEMENT_PARAM: &str = "paraminput0";
const FIRST_PARAM: &str = "ParamInput0";
const PARAM_PREFIX: &str = "ParamInput";
const PARAMETER_SUFFIX: &str = "ComponentParameter";
/// The struct of a canvas widget's own parameter that is a number (not a whole one) ends so.
const NUMBER_INPUT: &str = "InputNumber";
/// A variable whose name starts with this sizes the layout.
const LAYOUT_MARK: char = '_';
const BINDING_PREFIX: &str = "BuildingBlocks_Bindings";
const CONDITION_PREFIX: &str = "BuildingBlocks_StyleSelectorCondition";
const OPERATION_PREFIXES: [&str; 2] = ["BindingsOperation_", "BindingsOperations_"];
const TAG_FIELDS: [&str; 5] = [
    "PrimaryStateTag",
    "SecondaryStateTag",
    "TertiaryStateTag",
    "QuarternaryStateTag",
    "QuinaryStateTag",
];
/// The text size of a heading style on a ship display, in canvas units, for a text field the records give no size. INFERRED: the
/// display header's own size entry is 36; the other headings keep the steps between them.
const HEADING_PX: [(&str, f64); 6] = [
    ("Heading1", 36.0),
    ("Heading2", 32.0),
    ("Heading3", 28.0),
    ("Heading4", 24.0),
    ("Heading5", 21.0),
    ("Heading6", 18.0),
];
pub(crate) const DEFAULT_TEXT_PX: f64 = 20.0;
/// The line of a ring the records give no width. INFERRED.
/// The `flex-shrink` of a CSS item that says nothing.
const CSS_SHRINK: f64 = 1.0;
/// The start of the direction of a flex layout that stacks its items.
const COLUMN: &str = "Column";
/// The mode of a size that is a share of the box around.
const PERCENT_MODE: &str = "Percent";
/// The widget the game draws into while it runs.
const RUNTIME_IMAGE_KIND: &str = "WidgetRuntimeImage";
/// The renderer of a widget drawn as a surface of its own with a material, and the material's file.
const PRIMITIVE_RENDERER: &str = "Primitive";
const MATERIAL_SUFFIX: &str = ".mtl";
/// The part of the material's texture such a surface shows: its start and size, by the fields a style writes and the
/// widget's own vectors.
const UV_FIELDS: [(&str, &str, &str); 4] = [
    ("UStart", "UVStart", "x"),
    ("VStart", "UVStart", "y"),
    ("USize", "UVSize", "x"),
    ("VSize", "UVSize", "y"),
];
/// The material of a surface other widgets are rendered into.
const RTT_MATERIAL: &str = "default_rtt.mtl";
const METER_STROKE: f64 = 4.0;
/// The most items of a list drawn: more than a screen shows.
const MAX_LIST_ITEMS: usize = 16;
const LIST_KIND: &str = "WidgetList";
const SCROLL_BAR_KIND: &str = "ComponentScrollBar";
/// The most component parameters a canvas widget hands down.
const PARAM_SLOTS: usize = 16;
/// The start of a variable that names the canvas of a canvas widget the records leave empty (game code fills it), by the
/// widget's name in lower case.
pub const SLOT_PREFIX: &str = "canvas:";
/// The fields a style writes over a widget's flex layout, and their names in `flex_json`.
const FLEX_FIELDS: [(&str, &str); 4] = [
    ("FlexDirection", "dir"),
    ("FlexAxisJustification", "main"),
    ("FlexCrossAxisJustification", "cross"),
    ("FlexItemAlignment", "item"),
];
const LIST_INDEX: &str = "ListIndex";
const COUNT_FIRST: &str = "First";
const ANIMATION_MODIFIER: &str = "FieldModifierAnimation";
const REVERSE_DIRECTION: &str = "Reverse";
const ALTERNATE_DIRECTION: &str = "Alternate";
const RECORD_REF_FIELD: &str = "CanvasReferenceRecord";

/// The value a binding variable is given (a text, a key or a record name, a flag, a number).
#[derive(Clone, Debug, PartialEq)]
pub enum Var {
    Bool(bool),
    Num(f64),
    Str(String),
    /// A text ready to show (a formatted number), not a localization key.
    Lit(String),
}

impl Var {
    fn truthy(&self) -> bool {
        match self {
            Var::Bool(b) => *b,
            Var::Num(n) => *n != 0.0,
            Var::Str(s) | Var::Lit(s) => !s.is_empty(),
        }
    }
    fn num(&self) -> f64 {
        match self {
            Var::Bool(b) => f64::from(*b),
            Var::Num(n) => *n,
            Var::Str(_) | Var::Lit(_) => 0.0,
        }
    }
    fn text(&self) -> String {
        match self {
            Var::Str(s) | Var::Lit(s) => s.clone(),
            Var::Num(n) => format!("{n}"),
            Var::Bool(_) => String::new(),
        }
    }
}

/// What a canvas is flattened with.
pub struct Ctx<'a> {
    pub d: &'a Dcb,
    pub loc: TextOf<'a>,
    /// Name of the brand style record (`S_DRAK_HUD`), empty for none.
    pub brand: String,
    pub palette: HashMap<&'static str, Rgba>,
    /// Binding variables by lower-case name.
    pub vars: HashMap<String, Var>,
    /// Width over height of the screen, for the canvases that tag their widgets by it (`aspectRatioLibrary`).
    pub aspect: f64,
    /// Whether the styles of a canvas reach the canvases nested in it, an animation whose timeline is a record of its own is run to
    /// its end, the empty inputs of a binding are passed over, a switch on a text is read, a binding may name a list's
    /// variable and a layout wraps.  The head-up display needs all of it.  A cockpit display does not ask for it: its pages fade in from nothing by such
    /// animations, which this reading would leave unseen.  It also turns a reversed animation to its start.
    pub deep_styles: bool,
    /// Whether the styles of a canvas reach the canvases nested in it (see `deep_styles`, which implies it), and the looks a
    /// cockpit display's brand styles give are read: fonts, the direction and alignment of layouts, chamfered corners, segments,
    /// sliced frames, clipping and letter spacing.
    pub looks: bool,
    /// Whether a list's row keeps the children it has in the canvas's library (the rows of the chat window and the tiles of the
    /// inventory screen do), a binding may change a text's case, and one may place a widget by the fields `PosX` and `PosY`, whose
    /// numbers win over a whole number given under the same name (the equipment slots of the inventory screen).
    pub library_rows: bool,
    /// The inventory screen's ways: a button of the game's style kits is given the label it is authored with, and what was last
    /// changed was changed long enough ago for what waits on that to show.
    pub inventory: bool,
    /// Whether a plain box draws the vector picture of its fill (`svgFill`): the art of the ship's flight display (its bars,
    /// diagrams and boxes).  The other screens do not ask for it.
    pub svg_fills: bool,
}

/// What the bindings of one canvas read: the parameters its canvas widget hands down, and the namespace its own variables are
/// under (the `urlPostfix` of the canvas widgets around it, lower-case, ending in `/`; empty at the root).
#[derive(Clone, Copy)]
struct Scope<'a> {
    params: &'a [Slot],
    ns: &'a str,
    /// What the clone being drawn writes over widgets of the one it copies (`BuildingBlocks_FieldModifierPair`).
    over: &'a [Value],
}

/// The variable a binding node names: under the canvas's namespace when the node inherits it and the name is not absolute.
fn variable_name(node: &Value, ns: &str) -> String {
    let name = text(node.get("binding")).to_lowercase();
    match name.strip_prefix('/') {
        Some(absolute) => absolute.to_string(),
        None if flag(node.get("inheritsNamespace"), false) => format!("{ns}{name}"),
        None => name,
    }
}

/// A text already in both languages as one value of a [`Var::Lit`].
pub(crate) fn both(en: &str, es: &str) -> String {
    format!("{en}{LANGUAGE_SEPARATOR}{es}")
}

/// Whether a variable is a sizing constant of the layout (a pip's height), which is no measurement.
fn sizes_layout(name: &str) -> bool {
    name.rsplit('/')
        .next()
        .is_some_and(|n| n.starts_with(LAYOUT_MARK))
}

/// The namespace under the one `ns` of a canvas widget with this `urlPostfix`.
fn namespace(ns: &str, postfix: &str) -> String {
    let postfix = postfix.trim_matches('/').to_lowercase();
    if postfix.is_empty() {
        ns.to_string()
    } else {
        format!("{ns}{postfix}/")
    }
}

/// A number as a binding writes it: `places` decimals, at least `zeros` integer digits, trailing zeros kept or cut.
fn number_text(x: f64, places: usize, zeros: usize, trailing: bool) -> String {
    let mut t = format!("{x:.places$}");
    if !trailing && t.contains('.') {
        t = t.trim_end_matches('0').trim_end_matches('.').to_string();
    }
    let digits = t
        .trim_start_matches('-')
        .split('.')
        .next()
        .map_or(0, str::len);
    if digits < zeros {
        t.insert_str(usize::from(t.starts_with('-')), &"0".repeat(zeros - digits));
    }
    t
}

/// The value of a parameter slot a node of `kind` reads: the parameters are typed, so a flag and a number can share a slot; else
/// the last given.
fn parameter(slot: &[(Var, bool)], kind: &str) -> Option<(Var, bool)> {
    let wanted = |v: &Var| match v {
        Var::Bool(_) => kind.starts_with("Boolean"),
        Var::Num(_) => kind.starts_with("Number") || kind.starts_with("Integer"),
        Var::Str(_) | Var::Lit(_) => kind.starts_with("String") || kind.starts_with("Locali"),
    };
    slot.iter()
        .rev()
        .find(|(v, _)| wanted(v))
        .or_else(|| slot.last())
        .cloned()
}

/// The parameter slot a component parameter node reads.
fn slot_of(node: &Value) -> Option<usize> {
    text(node.get("parameter"))
        .strip_prefix(PARAM_PREFIX)
        .and_then(|n| n.parse().ok())
}

/// The values handed down for one parameter, each with whether the data behind it was given.
type Slot = Vec<(Var, bool)>;

/// A looping fade: the seconds of a cycle, whether every other cycle runs backwards, and (moment 0 to 1, share of the widget's
/// alpha).
#[derive(Debug, PartialEq)]
struct Flash {
    duration: f64,
    alternate: bool,
    keys: Vec<(f64, f64)>,
}

/// What a style condition sees of a widget.
#[derive(Clone, Debug, Default, PartialEq)]
struct Sel {
    kind: &'static str,
    tags: HashSet<String>,
    /// The place of a list's element among them, from 0. INFERRED: what a condition counts by is the elements of a list, not
    /// the children of any box (the shields page's hologram is a first child with the tag of its front face).
    nth: Option<usize>,
}

fn text(v: Option<&Value>) -> &str {
    v.and_then(Value::as_str).unwrap_or("")
}

/// A value of the data as a variable's: a flag, a text, else a number.
fn var_of(v: &Value) -> Var {
    match v {
        Value::Bool(b) => Var::Bool(*b),
        Value::Str(s) => Var::Str(s.clone()),
        v => Var::Num(v.as_f64().unwrap_or(0.0)),
    }
}

/// The place of the list element whose variables are named under `ns` (`list/[0002]/`).
fn element_index(ns: &str) -> Option<u32> {
    ns.strip_suffix("]/")?.rsplit_once('[')?.1.parse().ok()
}

fn num(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(0.0)
}

fn flag(v: Option<&Value>, default: bool) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        _ => default,
    }
}

fn struct_of(v: &Value) -> &str {
    v.as_obj().map_or("", |o| o.struct_name.as_str())
}

fn list<'v>(v: &'v Value, key: &str) -> &'v [Value] {
    v.get(key).and_then(Value::as_list).unwrap_or(&[])
}

/// The guid a tag value names (a record reference, a guid or its text).
fn tag_id(v: &Value) -> Option<String> {
    let s = match v {
        Value::Ref(i, g) if *i != NULL_INDEX => g.clone(),
        Value::Guid(g) | Value::Str(g) => g.rsplit('.').next().unwrap_or("").to_string(),
        _ => return None,
    };
    Some(s).filter(|s| !s.is_empty() && s != "null")
}

impl Ctx<'_> {
    fn follow(&self, v: &Value) -> Value {
        // a class instance left unread at the depth the canvas was decoded is read the same way as a pointer
        let v = match v {
            Value::ClassRef(s, i) => Value::Strong(*s, *i),
            v => v.clone(),
        };
        self.d.deref(v, 0, DECODE_DEPTH).unwrap_or(Value::Null)
    }

    /// The record a value names: a reference, or a record name.
    pub(crate) fn record(&self, v: &Value) -> Option<usize> {
        match v {
            Value::Ref(i, guid) if *i != NULL_INDEX => (0..self.d.n_rec).find(|&r| {
                self.d
                    .record_guid_bytes(r)
                    .is_ok_and(|b| guid_str(b) == *guid)
            }),
            Value::Str(name) if !name.is_empty() && name != "null" => {
                self.d.find_records(name, true).first().copied()
            }
            _ => None,
        }
    }

    fn record_value(&self, rec: usize, depth: usize) -> Value {
        self.d
            .record(rec)
            .ok()
            .and_then(|r| self.d.record_data(&r, depth).ok())
            .unwrap_or(Value::Null)
    }

    fn short_name(&self, rec: usize) -> String {
        self.d
            .record_name(rec)
            .map(|n| n.rsplit('.').next().unwrap_or("").to_string())
            .unwrap_or_default()
    }

    // ---- bindings

    fn input(&self, op: &Value, key: &str, sc: Scope, depth: usize) -> Option<Var> {
        let v = op.get(key)?;
        let node = self.follow(v);
        node.as_obj()?;
        self.eval(&node, sc, depth + 1)
    }

    /// The value of a binding node, `None` for a node not read here (the field then keeps what the canvas gives).
    fn eval(&self, node: &Value, sc: Scope, depth: usize) -> Option<Var> {
        if depth > MAX_DEPTH {
            return None;
        }
        let name = struct_of(node);
        let kind = name
            .strip_prefix(BINDING_PREFIX)
            .or_else(|| OPERATION_PREFIXES.iter().find_map(|p| name.strip_prefix(p)))?;
        let variable = || self.vars.get(&variable_name(node, sc.ns)).cloned();
        let params = sc.params;
        let inputs = |key: &str| -> Vec<bool> {
            list(node, key)
                .iter()
                .map(|i| self.follow(i))
                // an empty slot of the list is no input
                .filter(|n| n.as_obj().is_some() || !self.deep_styles)
                .map(|n| self.eval(&n, sc, depth + 1).is_some_and(|v| v.truthy()))
                .collect()
        };
        Some(match kind {
            // the screen waits a moment after a thing is chosen before it shows its details
            "IntegerTimestamp" if self.inventory => Var::Num(0.0),
            "BooleanVariable" => Var::Bool(variable().is_some_and(|v| v.truthy())),
            "IntegerVariable" | "NumberVariable" => Var::Num(variable().map_or(0.0, |v| v.num())),
            "StringVariable" | "LocalizedVariable" => match variable() {
                Some(ready @ Var::Lit(_)) => ready,
                other => Var::Str(other.map_or(String::new(), |v| v.text())),
            },
            _ if kind.ends_with(PARAMETER_SUFFIX) => {
                match slot_of(node).and_then(|s| parameter(params.get(s)?, kind)) {
                    Some((v, _)) => v,
                    None => match node.get("defaultValue")? {
                        Value::Bool(b) => Var::Bool(*b),
                        Value::Str(s) => Var::Str(s.clone()),
                        v => Var::Num(v.as_f64().unwrap_or(0.0)),
                    },
                }
            }
            "BooleanInvert" => Var::Bool(
                !self
                    .input(node, "input", sc, depth)
                    .is_some_and(|v| v.truthy()),
            ),
            "BooleanEvaluateAnd" => Var::Bool(inputs("inputs").iter().all(|&b| b)),
            "BooleanEvaluateOr" => Var::Bool(inputs("inputs").iter().any(|&b| b)),
            "BooleanFromStringIsEmpty" => Var::Bool(
                self.input(node, "input", sc, depth)
                    .is_none_or(|v| v.text().is_empty()),
            ),
            "BooleanFromInteger" => {
                let side = |k: &str| {
                    self.input(node, k, sc, depth)
                        .map_or_else(|| num(node.get("value")), |v| v.num())
                };
                let (l, r) = (side("inputL"), side("inputR"));
                Var::Bool(match text(node.get("type")) {
                    "Equal" => l == r,
                    "NotEqual" => l != r,
                    "Greater" => l > r,
                    "GreaterOrEqual" => l >= r,
                    "Less" => l < r,
                    "LessOrEqual" => l <= r,
                    _ => return None,
                })
            }
            "NumberFromBoolean" | "IntegerFromBoolean" => {
                let (key, fallback) = if self.input(node, "input", sc, depth)?.truthy() {
                    ("inputTrue", "isTrue")
                } else {
                    ("inputFalse", "isFalse")
                };
                self.input(node, key, sc, depth)
                    .unwrap_or_else(|| Var::Num(num(node.get(fallback))))
            }
            "LocalizedFromBoolean" | "StringFromBoolean" => {
                let on = self.input(node, "input", sc, depth)?.truthy();
                let (nested, own) = if on {
                    ("inputTrue", "isTrue")
                } else {
                    ("inputFalse", "isFalse")
                };
                self.input(node, nested, sc, depth)
                    .unwrap_or_else(|| Var::Str(text(node.get(own)).to_string()))
            }
            "BooleanFromNumber" => {
                let l = self
                    .input(node, "input", sc, depth)
                    .map_or(0.0, |v| v.num());
                let r = self
                    .input(node, "inputB", sc, depth)
                    .map_or_else(|| num(node.get("number")), |v| v.num());
                Var::Bool(match text(node.get("type")) {
                    "Equal" => l == r,
                    "NotEqual" => l != r,
                    "Greater" => l > r,
                    "GreaterOrEqual" => l >= r,
                    "Less" => l < r,
                    "LessOrEqual" => l <= r,
                    _ => return None,
                })
            }
            "NumberArithmatic" | "IntegerArithmatic" => {
                // one side may be the constant `amount`
                let side = |keys: [&str; 2]| {
                    keys.iter()
                        .find_map(|k| self.input(node, k, sc, depth))
                        .map_or_else(|| num(node.get("amount")), |v| v.num())
                };
                let (l, r) = (side(["input", "inputL"]), side(["inputB", "inputR"]));
                Var::Num(match text(node.get("type")) {
                    "Add" => l + r,
                    "Sub" => l - r,
                    "Mul" => l * r,
                    "Div" if r != 0.0 => l / r,
                    "Div" => 0.0,
                    // INFERRED: the remainder never goes below zero, as a heading does not
                    "Mod" if self.deep_styles && r != 0.0 => l.rem_euclid(r),
                    "Min" => l.min(r),
                    "Max" => l.max(r),
                    _ => return None,
                })
            }
            // the heading tape of the compass rounds its headings down
            "NumberFunction" if self.deep_styles && text(node.get("type")) == "Floor" => {
                Var::Num(self.input(node, "input", sc, depth)?.num().floor())
            }
            // the case a binding puts a text in: the chat window names a channel in capitals
            "LocalizedModifyCase" if self.library_rows => {
                let [en, es] = self.words(&self.input(node, "input", sc, depth)?);
                let [en, es] = if text(node.get("caseModifier")) == "Upper" {
                    [en.to_uppercase(), es.to_uppercase()]
                } else {
                    [en, es]
                };
                Var::Lit(both(&en, &es))
            }
            // a list's element can ask for its own place, which ends the namespace of its variables
            "IntegerBuiltInVariable" if text(node.get("type")) == LIST_INDEX => {
                Var::Num(f64::from(element_index(sc.ns)?))
            }
            "NumberFromInteger" => Var::Num(self.input(node, "input", sc, depth)?.num()),
            // `amount` decimals are kept
            "NumberRound" => {
                let step = 10f64.powf(num(node.get("amount")));
                Var::Num((self.input(node, "input", sc, depth)?.num() * step).round() / step)
            }
            "NumberClamp" => {
                let x = self
                    .input(node, "input", sc, depth)
                    .map_or(0.0, |v| v.num());
                Var::Num(
                    x.max(num(node.get("minValue")))
                        .min(num(node.get("maxValue"))),
                )
            }
            // cases of a text and what it gives
            "StringFromStringSwitch" if self.deep_styles => {
                let at = self
                    .input(node, "input", sc, depth)
                    .map_or(String::new(), |v| v.text())
                    .to_lowercase();
                let hit = list(node, "values")
                    .iter()
                    .map(|p| self.follow(p))
                    .find(|p| text(p.get("first")).to_lowercase() == at);
                Var::Str(
                    hit.as_ref()
                        .map_or_else(|| text(node.get("defaultValue")), |p| text(p.get("second")))
                        .to_string(),
                )
            }
            "TagFromBoolean" => {
                let on = self.input(node, "input", sc, depth)?.truthy();
                let (nested, own) = if on {
                    ("inputTrue", "isTrue")
                } else {
                    ("inputFalse", "isFalse")
                };
                self.input(node, nested, sc, depth)
                    .unwrap_or_else(|| Var::Str(node.get(own).and_then(tag_id).unwrap_or_default()))
            }
            "TagFromIntegerSwitch"
            | "LocalizationFromIntegerSwitch"
            | "StringFromIntegerSwitch"
            | "BooleanFromIntegerSwitch"
            | "NumberFromIntegerSwitch" => {
                let at = self
                    .input(node, "input", sc, depth)
                    .map_or(0.0, |v| v.num());
                // a switch with exceptions gives the default, or its opposite at one of them
                if let (Some(Value::List(exceptions)), "BooleanFromIntegerSwitch") =
                    (node.get("exceptions"), kind)
                {
                    let listed = exceptions.iter().any(|e| e.as_f64() == Some(at));
                    return Some(Var::Bool(flag(node.get("defaultValue"), false) != listed));
                }
                // a case is a pair: the number and what it gives
                let hit = list(node, "values")
                    .iter()
                    .map(|p| self.follow(p))
                    .find(|p| num(p.get("first")) == at)
                    .and_then(|p| p.get("second").cloned());
                let v = hit.or_else(|| node.get("defaultValue").cloned())?;
                match (&v, kind) {
                    (v, "BooleanFromIntegerSwitch") => Var::Bool(matches!(v, Value::Bool(true))),
                    (v, "NumberFromIntegerSwitch") => Var::Num(v.as_f64()?),
                    (
                        Value::Str(key),
                        "LocalizationFromIntegerSwitch" | "StringFromIntegerSwitch",
                    ) => Var::Str(key.clone()),
                    _ => Var::Str(tag_id(&v).unwrap_or_default()),
                }
            }
            "BooleanFromLocalizationIsEmpty" => Var::Bool(
                self.input(node, "input", sc, depth)
                    .is_none_or(|v| v.text().is_empty()),
            ),
            // a number nobody gave writes no text
            "LocalizedFromInteger" | "LocalizedFromNumber" => {
                if !self.given(node, sc, depth) {
                    return Some(Var::Lit(String::new()));
                }
                let x = self
                    .input(node, "input", sc, depth)
                    .map_or(0.0, |v| v.num());
                let places = num(node.get("nPlaces")) as usize;
                let zeros = num(node.get("nZeros")).max(num(node.get("defaultNZeros"))) as usize;
                Var::Lit(number_text(
                    x,
                    places,
                    zeros,
                    flag(node.get("trailingZeros"), false),
                ))
            }
            "LocalizationCombine" => {
                let side = |k: &str| self.input(node, k, sc, depth).map(|v| self.words(&v));
                let value = self.words(&Var::Str(text(node.get("value")).to_string()));
                let space = if flag(node.get("withSpace"), false) {
                    " "
                } else {
                    ""
                };
                let (left, right) = (side("inputL"), side("inputR"));
                // a unit alone, with nothing to measure, is not written
                if [&left, &right]
                    .iter()
                    .any(|s| s.as_ref().is_some_and(|w| w[0].is_empty()))
                {
                    return Some(Var::Lit(String::new()));
                }
                let join = |lang: usize| {
                    let parts = [
                        left.as_ref().map(|w| w[lang].clone()),
                        Some(value[lang].clone()),
                        right.as_ref().map(|w| w[lang].clone()),
                    ];
                    parts
                        .into_iter()
                        .flatten()
                        .filter(|p| !p.is_empty())
                        .collect::<Vec<_>>()
                        .join(space)
                };
                Var::Lit([join(0), join(1)].join(&LANGUAGE_SEPARATOR.to_string()))
            }
            _ => return None,
        })
    }

    /// Whether every variable read by the node's input tree was given: a component parameter nobody handed a value counts as
    /// not given, whatever its default.
    fn given(&self, node: &Value, sc: Scope, depth: usize) -> bool {
        if depth > MAX_DEPTH {
            return true;
        }
        if node.get("binding").is_some() {
            let name = variable_name(node, sc.ns);
            return !sizes_layout(&name) && self.vars.contains_key(&name);
        }
        if let Some(kind) = struct_of(node)
            .strip_prefix(BINDING_PREFIX)
            .filter(|k| k.ends_with(PARAMETER_SUFFIX))
        {
            return slot_of(node)
                .and_then(|s| parameter(sc.params.get(s)?, kind))
                .is_some_and(|(_, given)| given);
        }
        ["input", "inputB", "inputL", "inputR"]
            .iter()
            .filter_map(|k| node.get(k))
            .map(|v| self.follow(v))
            .all(|n| n.as_obj().is_none() || self.given(&n, sc, depth + 1))
    }

    /// The text of a value in English and Spanish: a ready text as it is (one per language when it holds both), a key looked up.
    fn words(&self, v: &Var) -> [String; 2] {
        match v {
            Var::Lit(s) => {
                let (en, es) = s.split_once(LANGUAGE_SEPARATOR).unwrap_or((s, s));
                [en.to_string(), es.to_string()]
            }
            Var::Str(key) if key.starts_with('@') && key != PLACEHOLDER_KEY && key != EMPTY_KEY => {
                (self.loc)(key).unwrap_or_default()
            }
            _ => Default::default(),
        }
    }

    /// The tag a `BuildingBlocks_AspectRatioLibrary` record gives a box of the screen's shape: that of its nearest ratio.
    fn aspect_tag(&self, library: &Value) -> Option<String> {
        let record = self.record(library)?;
        let value = self.record_value(record, DECODE_DEPTH);
        list(&value, "aspectRatioOptions")
            .iter()
            .map(|o| self.follow(o))
            .min_by(|a, b| {
                let off = |o: &Value| (num(o.get("aspectRatio")) - self.aspect).abs();
                off(a).total_cmp(&off(b))
            })
            .and_then(|o| o.get("tag").and_then(tag_id))
    }

    // ---- styles

    fn holds(&self, cond: &Value, me: &Sel, around: &[Sel]) -> bool {
        let name = struct_of(cond).strip_prefix(CONDITION_PREFIX).unwrap_or("");
        let all = |conds: &[Value], me: &Sel, around: &[Sel]| {
            conds
                .iter()
                .all(|c| self.holds(&self.follow(c), me, around))
        };
        let tags = |any: bool| {
            let mut wanted = list(cond, "tags").iter().filter_map(tag_id);
            if any {
                wanted.any(|t| me.tags.contains(&t))
            } else {
                wanted.all(|t| me.tags.contains(&t))
            }
        };
        match name {
            "Tag" => cond
                .get("tag")
                .and_then(tag_id)
                .is_some_and(|t| me.tags.contains(&t)),
            "NotTag" => !cond
                .get("tag")
                .and_then(tag_id)
                .is_some_and(|t| me.tags.contains(&t)),
            "AllOfTag" => tags(false),
            "AnyOfTag" => tags(true),
            "AllOfCondition" => all(list(cond, "conditions"), me, around),
            "AnyOfCondition" => list(cond, "conditions")
                .iter()
                .any(|c| self.holds(&self.follow(c), me, around)),
            "Type" => text(cond.get("type")) == me.kind,
            "Parent" => around
                .split_last()
                .is_some_and(|(p, rest)| all(list(cond, "conditions"), p, rest)),
            "Ancestor" => (0..around.len()).rev().any(|i| {
                around.get(i).is_some_and(|a| {
                    all(list(cond, "conditions"), a, around.get(..i).unwrap_or(&[]))
                })
            }),
            // `count` items from the one `offset` places after the first; other ways of counting are not read
            "Count" => {
                let from = num(cond.get("offset")) as usize;
                text(cond.get("type")) == COUNT_FIRST
                    && me
                        .nth
                        .is_some_and(|n| n >= from && n - from < num(cond.get("count")) as usize)
            }
            // conditions on children are not read
            _ => false,
        }
    }

    fn matches(&self, entry: &Value, me: &Sel, around: &[Sel]) -> bool {
        list(entry, "conditionsList").iter().any(|l| {
            let l = self.follow(l);
            let conds = list(&l, "conditions");
            !conds.is_empty()
                && conds
                    .iter()
                    .all(|c| self.holds(&self.follow(c), me, around))
        })
    }

    /// The keyframes of an animation, from its own timeline or (with `deep_styles`) a timeline kept in a record of its own.
    fn keyframes(&self, a: &Value) -> Vec<Value> {
        let Some(mut timeline) = a.get("animationTimeline").map(|t| self.follow(t)) else {
            return Vec::new();
        };
        if let Some(record) = timeline
            .get("timelineRecord")
            .and_then(|r| self.record(r))
            .filter(|_| self.deep_styles)
        {
            let value = self.record_value(record, DECODE_DEPTH);
            let Some(inner) = value.get("timeline").map(|t| self.follow(t)) else {
                return Vec::new();
            };
            timeline = inner;
        }
        list(&timeline, "keyframes")
            .iter()
            .map(|k| self.follow(k))
            .collect()
    }

    /// The field modifiers of one keyframe.
    fn frame_fields(&self, frame: &Value) -> Vec<Value> {
        list(frame, "modifiers")
            .iter()
            .filter_map(|d| Some(self.follow(self.follow(d).get("modifier")?)))
            .collect()
    }

    /// The values an animation holds after it ended: those of its last keyframe (the first of one that runs backwards), none for one that
    /// loops or does not hold.
    fn end_values(&self, modifier: &Value) -> Vec<(String, Value)> {
        let Some(a) = modifier.get("value").map(|v| self.follow(v)) else {
            return Vec::new();
        };
        if text(a.get("fillMode")) != "Forward" || flag(a.get("loopIndefinitely"), false) {
            return Vec::new();
        }
        let frames = self.keyframes(&a);
        let in_order =
            |x: &&Value, y: &&Value| num(x.get("percent")).total_cmp(&num(y.get("percent")));
        let end = if self.deep_styles && text(a.get("direction")) == REVERSE_DIRECTION {
            frames.iter().min_by(in_order)
        } else {
            frames.iter().max_by(in_order)
        };
        let Some(last) = end else { return Vec::new() };
        self.frame_fields(last)
            .iter()
            .filter_map(|m| {
                Some((
                    m.get("field")?.as_str()?.to_string(),
                    m.get("value")?.clone(),
                ))
            })
            .collect()
    }

    /// The looping animation of a style that flashes its widget.  Only fading is read: the alpha, and the alpha of a fill colour the animation
    /// adds to the widget's own (INFERRED: the colour it adds is white, so only its alpha shows).
    fn flash(&self, modifier: &Value) -> Option<Flash> {
        let a = self.follow(modifier.get("value")?);
        let duration = num(a.get("duration"));
        if !flag(a.get("loopIndefinitely"), false) || duration <= 0.0 {
            return None;
        }
        let reverse = text(a.get("direction")) == REVERSE_DIRECTION;
        let mut keys: Vec<(f64, f64)> = self
            .keyframes(&a)
            .iter()
            .flat_map(|frame| {
                let at = num(frame.get("percent"));
                let at = if reverse { 1.0 - at } else { at };
                self.frame_fields(frame).into_iter().filter_map(move |m| {
                    let share = match text(m.get("field")) {
                        "Alpha" => num(m.get("value")),
                        "FillColor" => {
                            m.get("color")?.get("color")?.get("a")?.as_f64()? / f64::from(u8::MAX)
                        }
                        _ => return None,
                    };
                    Some((at, share))
                })
            })
            .collect();
        keys.sort_by(|a, b| a.0.total_cmp(&b.0));
        (!keys.is_empty()).then(|| Flash {
            duration,
            alternate: text(a.get("direction")) == ALTERNATE_DIRECTION,
            keys,
        })
    }

    /// The entries of a shared style record.
    fn shared(&self, v: Option<&Value>) -> Vec<Value> {
        v.and_then(|v| self.record(v)).map_or_else(Vec::new, |r| {
            list(&self.record_value(r, DECODE_DEPTH), "entries")
                .iter()
                .map(|e| self.follow(e))
                .collect()
        })
    }

    fn entries_of(&self, block: Option<&Value>) -> Vec<Value> {
        let Some(b) = block else { return Vec::new() };
        let b = self.follow(b);
        let mut out = self.shared(b.get("sharedStyles"));
        out.extend(list(&b, "entries").iter().map(|e| self.follow(e)));
        out
    }

    /// Every style entry of a canvas for the brand, in the order they apply (see the module doc).
    fn style_entries(&self, canvas: &Value) -> Vec<Value> {
        let mut out = vec![];
        out.extend(self.entries_of(canvas.get("defaultStyles").filter(|b| b.as_obj().is_some())));
        let brands: Vec<(String, &Value)> = list(canvas, "brandStyles")
            .iter()
            .filter_map(|b| {
                Some((
                    self.short_name(self.record(self.follow(b).get("brandIdentifier")?)?),
                    b,
                ))
            })
            .collect();
        let names: Vec<&str> = brands.iter().map(|(n, _)| n.as_str()).collect();
        for wanted in self.brand.split(BRAND_SEPARATOR) {
            if let Some(pick) = brand_among(wanted, &names) {
                out.extend(self.entries_of(brands.get(pick).map(|(_, b)| *b)));
            }
        }
        out.extend(
            list(canvas, "embeddedStyles")
                .iter()
                .map(|e| self.follow(e)),
        );
        out
    }
}

/// The position of the style a canvas has for the wanted brand: the same name, else the last (newest year) of its variants.
pub fn brand_among(wanted: &str, names: &[&str]) -> Option<usize> {
    if wanted.is_empty() {
        return None;
    }
    let variant = format!("{wanted}_2");
    names.iter().position(|n| *n == wanted).or_else(|| {
        (0..names.len())
            .filter(|&i| names[i].starts_with(&variant))
            .max_by_key(|&i| names[i])
    })
}

/// The fields of a widget a style entry or a binding can write, by their names in the data.
#[derive(Default)]
struct Fields {
    values: HashMap<String, Value>,
}

impl Fields {
    fn get(&self, k: &str) -> Option<&Value> {
        self.values.get(k)
    }
    fn num(&self, k: &str) -> Option<f64> {
        self.values.get(k).and_then(Value::as_f64)
    }
}

/// The place of a widget among the items of its box, `None` for the first place (the default).
fn order_of(ctx: &Ctx, w: &Value) -> Option<f64> {
    let common = w.get("layoutItemCommon").map(|c| ctx.follow(c));
    Some(num(common.as_ref().and_then(|c| c.get("order")))).filter(|o| *o != 0.0)
}

fn selector_kind(kind: &str) -> &'static str {
    match kind {
        "DisplayWidget" => "Base",
        "WidgetTextField" | "WidgetText" => "Text",
        "WidgetCard" => "Card",
        "WidgetCustomShape" => "CustomShape",
        "WidgetCanvas" => "Canvas",
        "WidgetImage" => "Image",
        "WidgetRuntimeImage" => "RuntimeImage",
        "WidgetIcon" => "Icon",
        _ => "",
    }
}

/// Where a canvas is being placed.
struct Place<'a> {
    parent: i64,
    around: &'a [Sel],
    params: &'a [Slot],
    ns: &'a str,
    /// The styles of the canvases around: they reach the widgets of the canvases nested in them, under those canvases' own.
    inherited: &'a [Value],
}

fn size_json(w: Option<&Value>, over: Option<f64>, behaviour: Option<&str>) -> Json {
    let v = over.unwrap_or_else(|| num(w.and_then(|o| o.get("value"))));
    json!({"v": v, "m": behaviour.filter(|b| !b.is_empty()).unwrap_or_else(|| text(w.and_then(|o| o.get("behavior"))))})
}

/// The colour a widget's field gives: what a style or binding wrote, else what the widget has.
fn colour_field(ctx: &Ctx, fields: &Fields, key: &str, own: Option<&Value>) -> Option<Rgba> {
    let v = ctx.follow(fields.get(key).or(own)?);
    colour_of(&v, &ctx.palette).or_else(|| {
        // a colour override block: a palette name and an alpha
        let mut c = *ctx.palette.get(text(v.get("color")))?;
        c[3] *= v.get("alpha").and_then(Value::as_f64).unwrap_or(1.0);
        Some(c)
    })
}

const BORDER_SIDES: [(&str, &str); 4] = [
    ("top", "Top"),
    ("right", "Right"),
    ("bottom", "Bottom"),
    ("left", "Left"),
];
const BORDER_CORNERS: [(&str, &str); 4] = [
    ("topLeftRadius", "TopLeft"),
    ("topRightRadius", "TopRight"),
    ("bottomRightRadius", "BottomRight"),
    ("bottomLeftRadius", "BottomLeft"),
];

/// Whether a size (as `size_json` writes it) is all of the box around.
fn whole_width(size: &Json) -> bool {
    size["m"] == PERCENT_MODE && size["v"].as_f64().is_some_and(|v| v >= 1.0)
}

fn border_json(ctx: &Ctx, w: &Value, fields: &Fields) -> Json {
    let b = w.get("border");
    let mut widths = [0.0; 4];
    let mut colour = None;
    for (i, (side, field)) in BORDER_SIDES.iter().enumerate() {
        let own = b.and_then(|b| b.get(side));
        widths[i] = fields
            .num(&format!("Border{field}Width"))
            .unwrap_or_else(|| num(own.and_then(|s| s.get("width"))));
        if widths[i] > 0.0 && colour.is_none() {
            colour = colour_field(
                ctx,
                fields,
                &format!("BorderColor{field}"),
                own.and_then(|s| s.get("color")),
            );
        }
    }
    let radius = BORDER_CORNERS.map(|(key, field)| {
        fields
            .num(&format!("Border{field}Radius"))
            .unwrap_or_else(|| {
                num(b
                    .and_then(|b| b.get(key))
                    .and_then(|c| c.get("radius"))
                    .and_then(|r| r.get("value")))
            })
    });
    if widths.iter().all(|&x| x <= 0.0) && radius.iter().all(|&x| x <= 0.0) {
        return Json::Null;
    }
    // a border with no colour of its own takes the brand's Base (INFERRED)
    json!({"w": widths, "r": radius, "c": colour.or_else(|| ctx.palette.get("Base").copied())})
}

/// The field of the colour a shape or picture is drawn in.
const FILL_FIELD: &str = "FillColor";
/// The end of the struct name of a text field.
const TEXT_FIELD: &str = "WidgetTextField";
/// The colour of an icon no style colours.
const PLAIN_ICON: [u8; 4] = [255, 255, 255, 1];
/// What the name of a family's plain face ends in.
const PLAIN_FACE: [&str; 3] = ["-regular", "-Regular", " regular"];
/// The suffix of the fields that give a widget a state tag.
const STATE_TAG_SUFFIX: &str = "StateTag";

/// Whether a widget stays off until a state it is in: a field gives it a state tag, and its canvas has an entry that turns on the
/// widgets carrying one of its tags together with another (INFERRED: `ORIG`'s low power message is authored active, yet only its
/// canvas's entry for that state can be what shows it).
fn waits_for_state(ctx: &Ctx, entries: &[Value], sel: &Sel, states: &HashSet<String>) -> bool {
    let turns_on = |entry: &Value| {
        list(entry, "modifiers").iter().any(|m| {
            let m = ctx.follow(m);
            text(m.get("field")) == "IsActive" && flag(m.get("value"), false)
        })
    };
    // the tags an entry asks the widget itself for, in all of its condition lists
    let tags = |entry: &Value| -> Vec<String> {
        list(entry, "conditionsList")
            .iter()
            .flat_map(|l| {
                let l = ctx.follow(l);
                list(&l, "conditions")
                    .iter()
                    .filter_map(|c| ctx.follow(c).get("tag").and_then(tag_id))
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    entries.iter().any(|entry| {
        let tags = tags(entry);
        turns_on(entry) && tags.len() > 1 && may_come_to(&tags, &sel.tags, states)
    })
}

/// Whether a widget with `own` tags may come to carry all of `tags`: it has one, and its state tags can give the others.
fn may_come_to(tags: &[String], own: &HashSet<String>, states: &HashSet<String>) -> bool {
    tags.iter().any(|t| own.contains(t))
        && tags.iter().all(|t| own.contains(t) || states.contains(t))
}

/// How deep the value of a binding is searched for the tags it can give.
const STATE_SEARCH_DEPTH: usize = 8;

/// Every tag the bindings `ops` of a widget's state tag fields name.
fn state_tags(ctx: &Ctx, ops: &[&Value]) -> HashSet<String> {
    fn search(ctx: &Ctx, v: &Value, depth: usize, out: &mut HashSet<String>) {
        if depth == 0 {
            return;
        }
        match v {
            Value::Obj(o) => o
                .fields
                .iter()
                .for_each(|(_, v)| search(ctx, v, depth - 1, out)),
            Value::List(l) => l.iter().for_each(|v| search(ctx, v, depth - 1, out)),
            Value::Strong(..) | Value::ClassRef(..) => search(ctx, &ctx.follow(v), depth - 1, out),
            v => out.extend(tag_id(v)),
        }
    }
    let mut out = HashSet::new();
    ops.iter()
        .filter(|op| text(op.get("field")).ends_with(STATE_TAG_SUFFIX))
        .for_each(|op| search(ctx, op, STATE_SEARCH_DEPTH, &mut out));
    out
}

/// Whether a bound height can be that of `w`: a share of the box around that the canvas gives below the whole stays at most the whole.
fn share_fits(w: &Value, bound: &Value) -> bool {
    let height = w.get("sizing").and_then(|s| s.get("height"));
    let own = num(height.and_then(|h| h.get("value")));
    let share = text(height.and_then(|h| h.get("behavior"))) == "Percent";
    !(share && own > 0.0 && own < 1.0 && bound.as_f64().is_some_and(|x| x > 1.0))
}

/// Where the style kit keeps the vector pictures of its icon presets.
const PRESET_ICONS: &str = "UI/Textures/Vector/General/ModularKit/Widgets/IconWidget/";

/// The picture of an icon that names a preset of the style kit (`ArrowCaratLeft` -> `arrow_carat_left.svg`: INFERRED from the
/// names of the pictures), `None` for one without or not shown.
pub(crate) fn preset_icon(w: &Value) -> Option<String> {
    let p = w
        .get("iconProperties")
        .filter(|p| flag(p.get("show"), true))?;
    let preset = text(p.get("iconPreset"));
    if preset.is_empty() || preset == "None" {
        return None;
    }
    let mut name = String::new();
    for c in preset.chars() {
        if c.is_ascii_uppercase() && !name.is_empty() {
            name.push('_');
        }
        name.push(c.to_ascii_lowercase());
    }
    Some(format!("{PRESET_ICONS}{name}.svg"))
}

/// The sides of a sliced picture, in the order a style's fields and the data give them.
const SLICE_SIDES: [(&str, &str); 4] = [
    ("NineSliceTop", "top"),
    ("NineSliceRight", "right"),
    ("NineSliceBottom", "bottom"),
    ("NineSliceLeft", "left"),
];

/// What shapes a widget's box beyond its size, colour and border: cut corners, a background drawn in segments, a picture cut in
/// nine, what it clips and how it is stretched.
fn looks_of(ctx: &Ctx, w: &Value, fields: &Fields, o: &mut Map<String, Json>) {
    let on = |field: &str, own: bool| {
        fields.get(field).map_or(own, |v| {
            matches!(v, Value::Bool(true)) || v.as_f64().is_some_and(|x| x != 0.0)
        })
    };
    let border = w.get("border");
    let chamfer = BORDER_CORNERS.map(|(key, field)| {
        on(
            &format!("Enable{field}BorderChamfer"),
            flag(
                border
                    .and_then(|b| b.get(key))
                    .and_then(|c| c.get("chamfer")),
                false,
            ),
        )
    });
    if chamfer.contains(&true) {
        o.insert("chamfer".into(), json!(chamfer));
    }
    let segmented = w.get("segmentedFill");
    if on(
        "EnableSegmentedFill",
        flag(segmented.and_then(|s| s.get("enable")), false),
    ) {
        let length = |field: &str, own: &str| {
            fields.num(field).unwrap_or_else(|| {
                num(segmented
                    .and_then(|s| s.get(own))
                    .and_then(|s| s.get("value")))
            })
        };
        let colour = colour_field(
            ctx,
            fields,
            "SegmentColor",
            segmented.and_then(|s| s.get("segmentColor")),
        );
        o.insert(
            "segments".into(),
            json!({"size": length("SegmentSize", "segmentSize"), "space": length("SegmentSpacingSize", "spaceSize"),
                   "angle": fields.num("SegmentAngle").unwrap_or_else(|| num(segmented.and_then(|s| s.get("angle")))), "color": colour}),
        );
    }
    let svg = w.get("svgFill");
    if on(
        "EnableNineSliceRect",
        flag(svg.and_then(|s| s.get("enableNineSliceRect")), false),
    ) {
        let rect = svg.and_then(|s| s.get("nineSliceRect"));
        let sides = SLICE_SIDES.map(|(field, own)| {
            fields
                .num(field)
                .unwrap_or_else(|| num(rect.and_then(|r| r.get(own))))
        });
        let scale = fields
            .num("NineSliceScale")
            .unwrap_or_else(|| num(svg.and_then(|s| s.get("nineSliceScale"))));
        o.insert("slice".into(), json!({"rect": sides, "scale": scale}));
    }
    if text(w.get("overflow").and_then(|v| v.get("overflow"))).starts_with("Clip") {
        o.insert("clip".into(), json!(true));
    }
    let own = w.get("scale");
    let scale = [("ScaleX", "x"), ("ScaleY", "y")].map(|(field, axis)| {
        fields.num(field).unwrap_or_else(|| {
            own.and_then(|s| s.get(axis))
                .and_then(Value::as_f64)
                .unwrap_or(1.0)
        })
    });
    if scale != [1.0, 1.0] {
        o.insert("scale".into(), json!(scale));
    }
}

/// A surface a style gives a material (a maker's frame behind its displays) as the picture of that material, mirrored
/// where the widget is scaled by less than nothing. A material tiled over the surface is left out: only a part of its
/// texture can be drawn.
fn primitive_picture(w: &Value, fields: &Fields, o: &mut Map<String, Json>) {
    let Some(material) = fields
        .get("PrimitiveMaterialPath")
        .and_then(Value::as_str)
        .filter(|p| {
            let p = p.to_ascii_lowercase();
            p.ends_with(MATERIAL_SUFFIX) && !p.ends_with(RTT_MATERIAL)
        })
    else {
        return;
    };
    let settings = w.get("primitiveSettings");
    let uv = UV_FIELDS.map(|(field, own, axis)| {
        fields
            .num(field)
            .unwrap_or_else(|| num(settings.and_then(|s| s.get(own)).and_then(|v| v.get(axis))))
    });
    if !crop_of_a_texture(uv) {
        return;
    }
    o.insert("image".into(), json!(material));
    o.insert("uv".into(), json!(uv));
    o.remove("slice");
    let scale = o
        .get("scale")
        .and_then(|s| Some([s[0].as_f64()?, s[1].as_f64()?]));
    if let Some(scale) = scale {
        o.insert("flip".into(), json!(scale.map(|v| v < 0.0)));
        o.insert("scale".into(), json!(scale.map(f64::abs)));
    }
}

/// Whether a start and a size in texture coordinates name a part of the texture.
fn crop_of_a_texture([u, v, width, height]: [f64; 4]) -> bool {
    u >= 0.0 && v >= 0.0 && width > 0.0 && height > 0.0 && u + width <= 1.0 && v + height <= 1.0
}

/// The widgets that draw a picture.
const PICTURE_KINDS: [&str; 3] = ["WidgetCustomShape", "WidgetIcon", "WidgetImage"];

/// Whether a plain box's fill names a vector picture it draws as a shape.
fn fills_with_picture(w: &Value) -> bool {
    w.get("svgFill")
        .is_some_and(|s| !text(s.get("svgPath")).is_empty() && flag(s.get("renderShape"), true))
}

/// A widget leaned away from the screen (the rings under the contact lens's statuses) is drawn as short as it is seen.  INFERRED:
/// without perspective, about its pivot.
fn foreshorten(w: &Value, o: &mut Map<String, Json>) {
    let turn = |axis: &str| -> f64 {
        ["orientation", "orientationOffset"]
            .iter()
            .map(|field| num(w.get(field).and_then(|v| v.get(axis))))
            .sum()
    };
    // a turn about the x axis takes from the height, one about the y axis from the width
    let [across, down] = [turn("y"), turn("x")].map(|degrees| degrees.to_radians().cos().abs());
    if across == 1.0 && down == 1.0 {
        return;
    }
    let of = |i: usize| o.get("scale").and_then(|s| s[i].as_f64()).unwrap_or(1.0);
    let scale = [of(0) * across, of(1) * down];
    o.insert("scale".into(), json!(scale));
}

/// The text of a text field: the key a binding wrote (or the canvas gives), in both languages.
fn label_json(ctx: &Ctx, w: &Value, fields: &Fields) -> Json {
    let p = w.get("labelProperties");
    if p.is_some_and(|p| !flag(p.get("show"), true)) {
        return Json::Null;
    }
    // a plain text (`WidgetText`) has no component: its string and case are its own
    let part = |k: &str| p.map_or_else(|| w.get(k), |p| p.get(k));
    let heading = || text(part("style"));
    let upper = || {
        fields
            .get("CaseModifier")
            .and_then(Value::as_str)
            .unwrap_or_else(|| text(part("caseModifier")))
            == "Upper"
    };
    let style = || json!({"style": heading(), "upper": upper()});
    let written = GAME_TEXTS
        .iter()
        .find(|(name, _)| *name == text(w.get("name")))
        .and_then(|(_, variable)| ctx.vars.get(*variable))
        .map(|v| Value::Str(format!("{LIT_MARK}{}", v.text())));
    let bound = written
        .as_ref()
        .or_else(|| fields.get("ParamInput0"))
        .or_else(|| fields.get("Text"))
        .and_then(Value::as_str);
    if let Some(ready) = bound.and_then(|b| b.strip_prefix(LIT_MARK)) {
        let [en, es] = ctx.words(&Var::Lit(ready.to_string()));
        if en.is_empty() {
            return Json::Null;
        }
        let mut o = style();
        o["en"] = json!(en);
        o["es"] = json!(es);
        return o;
    }
    let key =
        bound.unwrap_or_else(|| text(p.map_or_else(|| w.get("locString"), |p| p.get("label"))));
    // a bound empty text shows nothing; a placeholder nobody filled shows nothing either
    if key.is_empty() || key == PLACEHOLDER_KEY || key == EMPTY_KEY {
        return Json::Null;
    }
    let Some([en, es]) = (ctx.loc)(key) else {
        return Json::Null;
    };
    json!({"key": key, "en": en, "es": es, "style": heading(), "upper": upper()})
}

/// The widgets another widget copies (a list's or a clone's template): not drawn where they are.  A scroll bar's target is the
/// list it scrolls, not a template.
fn templates(scene: &[Value]) -> HashSet<(u32, u32)> {
    scene
        .iter()
        .filter(|w| !struct_of(w).ends_with(SCROLL_BAR_KIND))
        .filter_map(|w| match w.get("target") {
            Some(Value::Weak(s, i) | Value::Strong(s, i)) => Some((*s, *i)),
            _ => None,
        })
        .collect()
}

fn pointer(v: Option<&Value>) -> Option<(u32, u32)> {
    match v {
        Some(Value::Weak(s, i) | Value::Strong(s, i)) if *s != NULL_INDEX => Some((*s, *i)),
        _ => None,
    }
}

/// Appends the widgets of the canvas record `rec` under `place` to `out`, in the order they are painted (parents before their
/// children, siblings by layer).
fn expand(ctx: &Ctx, rec: usize, place: &Place, depth: usize, out: &mut Vec<Json>) {
    let canvas = ctx.record_value(rec, CANVAS_DEPTH);
    // the widgets a list copies are kept in the canvas's library, with their children in the scene
    let top = ctx.record_value(rec, 0);
    let pointers = |key| {
        list(&top, key)
            .iter()
            .map(|v| pointer(Some(v)).unwrap_or((NULL_INDEX, 0)))
    };
    let ids: Vec<(u32, u32)> = pointers("scene").chain(pointers("library")).collect();
    let scene = [list(&canvas, "scene"), list(&canvas, "library")].concat();
    let scene = scene.as_slice();
    let mut skip = templates(scene);
    let library: HashSet<(u32, u32)> = pointers("library").collect();
    let row_child = |w: &Value| {
        ctx.library_rows && pointer(w.get("parent")).is_some_and(|p| library.contains(&p))
    };
    for (id, w) in ids.iter().zip(scene) {
        if row_child(w) {
            // copied with its row, even where an older list copies it on its own
            skip.remove(id);
        } else if library.contains(id) {
            skip.insert(*id);
        }
    }
    let mut entries = place.inherited.to_vec();
    entries.extend(ctx.style_entries(&canvas));
    let pos: HashMap<(u32, u32), usize> = ids.iter().enumerate().map(|(n, &id)| (id, n)).collect();
    let mut ops: HashMap<usize, Vec<&Value>> = HashMap::new();
    for op in list(&canvas, "operations") {
        if let Some(&n) = pointer(op.get("widget")).and_then(|p| pos.get(&p)) {
            ops.entry(n).or_default().push(op);
        }
    }
    let mut kids: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
    for (n, w) in scene.iter().enumerate() {
        if ids.get(n).is_some_and(|id| !skip.contains(id)) {
            // a widget whose parent is not in the scene belongs to a template (a list's item)
            match pointer(w.get("parent")) {
                None => kids.entry(None).or_default().push(n),
                Some(p) => {
                    if let Some(&at) = pos.get(&p) {
                        kids.entry(Some(at)).or_default().push(n);
                    }
                }
            }
        }
    }
    for v in kids.values_mut() {
        v.sort_by(|&a, &b| {
            num(scene[a].get("layer"))
                .total_cmp(&num(scene[b].get("layer")))
                .then(a.cmp(&b))
        });
    }
    let tree = Tree {
        scene,
        kids,
        ops,
        entries,
        pos,
    };
    let roots = tree.kids.get(&None).map_or(&[][..], Vec::as_slice);
    let text_root = |n: usize| {
        tree.scene
            .get(n)
            .is_some_and(|w| struct_of(w).ends_with(TEXT_FIELD))
    };
    // A text field standing outside the canvas's own tree of widgets is a leftover of its making (INFERRED: `ORIG`'s
    // diagnostics header keeps three, one over another at its corner).
    let drawn = |n: &&usize| !(ctx.looks && text_root(**n) && roots.iter().any(|&r| !text_root(r)));
    for &n in roots.iter().filter(drawn) {
        widget(
            ctx,
            &tree,
            n,
            None,
            place.parent,
            place.around,
            Scope {
                params: place.params,
                ns: place.ns,
                over: &[],
            },
            depth,
            out,
        );
    }
}

struct Tree<'a> {
    scene: &'a [Value],
    kids: HashMap<Option<usize>, Vec<usize>>,
    ops: HashMap<usize, Vec<&'a Value>>,
    entries: Vec<Value>,
    pos: HashMap<(u32, u32), usize>,
}

#[allow(clippy::too_many_arguments)]
fn widget(
    ctx: &Ctx,
    tree: &Tree,
    n: usize,
    nth: Option<usize>,
    parent: i64,
    around: &[Sel],
    sc: Scope,
    depth: usize,
    out: &mut Vec<Json>,
) {
    let Some(w) = tree.scene.get(n) else { return };
    let kind = struct_of(w)
        .strip_prefix(CANVAS_STRUCT_PREFIX)
        .unwrap_or("");
    let mut sel = Sel {
        kind: selector_kind(kind),
        tags: list(w, "styleTags").iter().filter_map(tag_id).collect(),
        nth,
    };
    if ctx.looks {
        sel.tags
            .extend(w.get("aspectRatioLibrary").and_then(|l| ctx.aspect_tag(l)));
    }
    let mut fields = Fields::default();
    // the values the bindings write, and whether the data behind each was given
    let mut bound: Vec<(&str, Var, bool)> = vec![];
    for op in tree.ops.get(&n).into_iter().flatten() {
        let field = text(op.get("field"));
        let Some(node) = op.get("input").map(|i| ctx.follow(i)) else {
            continue;
        };
        let Some(value) = ctx.eval(&node, sc, 0) else {
            continue;
        };
        if TAG_FIELDS.contains(&field) {
            sel.tags
                .extend(Some(value.text()).filter(|t| !t.is_empty()));
        } else {
            bound.push((field, value, ctx.given(&node, sc, 0)));
        }
    }
    // a widget's own entries (with no condition: always) apply after the canvas's
    let inline: Vec<Value> = list(w, "inlineStyles")
        .iter()
        .map(|e| ctx.follow(e))
        .collect();
    let applies = |entry: &&Value| ctx.matches(entry, &sel, around);
    let own = inline
        .iter()
        .filter(|e| list(e, "conditionsList").is_empty() || applies(e));
    // A text field draws its text in a widget of its own inside it (INFERRED: the styles that flash a readout ask for a text whose
    // parent has the readout's tags): its flashing entries are the field's too.
    let inner = (ctx.deep_styles && kind == "WidgetTextField").then(|| {
        let mut inside = around.to_vec();
        inside.push(sel.clone());
        (
            Sel {
                kind: sel.kind,
                tags: HashSet::new(),
                nth: None,
            },
            inside,
        )
    });
    let flashes_inside = |entry: &&Value| {
        inner
            .as_ref()
            .is_some_and(|(me, inside)| ctx.matches(entry, me, inside))
            && !applies(entry)
            && list(entry, "modifiers")
                .iter()
                .any(|m| ctx.flash(&ctx.follow(m)).is_some())
    };
    // An icon draws its picture in a shape of its own inside it (INFERRED, as for text fields: the styles that colour a header's
    // arrows ask for a shape whose parent has the icon's tags): what is given to that shape is the icon's.
    let shape = (ctx.looks && kind == "WidgetIcon").then(|| {
        let mut inside = around.to_vec();
        inside.push(sel.clone());
        (
            Sel {
                kind: selector_kind("WidgetCustomShape"),
                tags: HashSet::new(),
                nth: None,
            },
            inside,
        )
    });
    let colours_inside = |entry: &&Value| {
        shape
            .as_ref()
            .is_some_and(|(me, inside)| ctx.matches(entry, me, inside))
            && !applies(entry)
    };
    let mut flash = None;
    for entry in tree
        .entries
        .iter()
        .filter(|e| applies(e) || flashes_inside(e) || colours_inside(e))
        .chain(own)
    {
        let shape_only = colours_inside(&entry);
        for m in list(entry, "modifiers") {
            let m = ctx.follow(m);
            // the shape inside an icon only says what colour the icon is drawn in
            if shape_only && text(m.get("field")) != FILL_FIELD {
                continue;
            }
            if struct_of(&m).ends_with(ANIMATION_MODIFIER) {
                // the screen is seen as it is once its animations ended: one that holds its end leaves the last keyframe's values
                for (name, v) in ctx.end_values(&m) {
                    fields.values.insert(name, v);
                }
                if ctx.deep_styles {
                    flash = ctx.flash(&m).or(flash);
                }
                continue;
            }
            match m.get("field") {
                Some(Value::Str(name)) => {
                    // a colour is given as such, not as a value
                    if let Some(v) = m.get("value").or_else(|| m.get("color")) {
                        fields.values.insert(name.clone(), v.clone());
                    }
                }
                // a record reference: the field names itself by its own type
                Some(inner) => {
                    let inner = ctx.follow(inner);
                    if struct_of(&inner).ends_with(RECORD_REF_FIELD) {
                        if let Some(v) = inner.get("value") {
                            fields.values.insert(RECORD_REF_FIELD.into(), v.clone());
                        }
                    } else if let Some((name, v)) = enumerated_field(&inner) {
                        fields.values.insert(name.into(), v.clone());
                    }
                }
                None => {}
            }
        }
    }
    // a clone's own writing on the widget it copies
    for pair in sc.over {
        let target = pair.get("target").map(|t| ctx.follow(t));
        if target.is_some_and(|t| text(t.get("name")) == text(w.get("name"))) {
            if let Some(m) = pair.get("modifier").map(|m| ctx.follow(m)) {
                if let (Some(Value::Str(name)), Some(v)) = (m.get("field"), m.get("value")) {
                    fields.values.insert(name.clone(), v.clone());
                }
            }
        }
    }
    // bindings write over what the styles give
    for (field, value, _) in &bound {
        let v = match value {
            Var::Bool(b) => Value::Bool(*b),
            Var::Num(x) => Value::Float(*x),
            Var::Str(s) => Value::Str(s.clone()),
            Var::Lit(s) => Value::Str(format!("{LIT_MARK}{s}")),
        };
        // A height that is a share of the box around and comes out above the whole of it is not one the canvas meant (INFERRED:
        // `ORIG`'s pips read their column's count as their height): the canvas's own share stays.
        if ctx.looks && *field == "SizeY" && !share_fits(w, &v) {
            continue;
        }
        // an empty reference keeps the canvas's own
        if *field == RECORD_REF_FIELD && !value.truthy() {
            continue;
        }
        fields.values.insert((*field).to_string(), v);
    }
    let on = |k: &str, own: bool| {
        fields.get(k).map_or(own, |v| {
            matches!(v, Value::Bool(true)) || v.as_f64().is_some_and(|x| x != 0.0)
        })
    };
    let stated = tree
        .ops
        .get(&n)
        .into_iter()
        .flatten()
        .any(|op| text(op.get("field")).ends_with(STATE_TAG_SUFFIX));
    let states = state_tags(ctx, tree.ops.get(&n).map_or(&[][..], Vec::as_slice));
    let waits = ctx.looks && stated && waits_for_state(ctx, &tree.entries, &sel, &states);
    let own_active = flag(w.get("isActive"), true) && !waits;
    if !on("IsActive", own_active) {
        return;
    }

    let sizing = w.get("sizing");
    let pad = w.get("padding");
    let padding = [
        ("top", "PaddingTop"),
        ("right", "PaddingRight"),
        ("bottom", "PaddingBottom"),
        ("left", "PaddingLeft"),
    ]
    .map(|(k, f)| {
        fields
            .num(f)
            .unwrap_or_else(|| num(pad.and_then(|p| p.get(k))))
    });
    let xy = |own: &str, fx: &str, fy: &str| {
        let o = w.get(own);
        [
            fields
                .num(fx)
                .unwrap_or_else(|| num(o.and_then(|o| o.get("x")))),
            fields
                .num(fy)
                .unwrap_or_else(|| num(o.and_then(|o| o.get("y")))),
        ]
    };
    let flex = w
        .get("layoutPolicy")
        .map(|p| ctx.follow(p))
        .filter(|f| !text(f.get("direction")).is_empty());
    let item = w
        .get("layoutPolicyItem")
        .map(|i| ctx.follow(i))
        .filter(|i| i.as_obj().is_some());
    let grow = |k| item.as_ref().map_or(0.0, |i| num(i.get(k)));
    let background = w.get("background");
    // a picture the game renders while it runs has nothing to show, not even its background
    let shows_bg = kind != RUNTIME_IMAGE_KIND
        && on(
            "EnableBackground",
            background.is_some_and(|b| flag(b.get("enable"), false)),
        )
        && text(w.get("rendererType")) != "None";
    // A surface of the render-to-texture material shows what is drawn into it (the widgets it holds), not its own colour.
    let holder = text(
        w.get("primitiveSettings")
            .and_then(|p| p.get("primitiveMaterialPath")),
    )
    .to_ascii_lowercase()
    .ends_with(RTT_MATERIAL);
    let shows_bg = shows_bg && !(holder && kind == "WidgetCard");
    // A colour under a material a style gives multiplies that material, which is not drawn: alone it would be a flat block.
    let shows_bg = shows_bg
        && fields
            .get("PrimitiveMaterialPath")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty);
    let bg = shows_bg
        .then(|| {
            colour_field(
                ctx,
                &fields,
                "BackgroundColor",
                background.and_then(|b| b.get("color")),
            )
        })
        .flatten();
    let mut o = Map::new();
    o.insert("kind".into(), json!(kind));
    o.insert("name".into(), json!(text(w.get("name"))));
    o.insert("parent".into(), json!(parent));
    o.insert("active".into(), json!(true));
    let sized = |axis: &str, key: &str, value: &str, behaviour: &str| {
        with_limits(
            size_json(
                sizing.and_then(|s| s.get(key)),
                fields.num(value),
                fields.get(behaviour).and_then(Value::as_str),
            ),
            sizing,
            axis,
            1.0,
        )
    };
    o.insert(
        "w".into(),
        sized("Width", "width", "SizeX", "WidthBehavior"),
    );
    o.insert(
        "h".into(),
        sized("Height", "height", "SizeY", "HeightBehavior"),
    );
    o.insert("pad".into(), json!(padding));
    o.insert("anchor".into(), json!(xy("anchor", "AnchorX", "AnchorY")));
    o.insert("pivot".into(), json!(xy("pivot", "PivotX", "PivotY")));
    let mut pos = xy("position", "PositionX", "PositionY");
    if ctx.library_rows {
        pos = [
            fields.num("PosX").unwrap_or(pos[0]),
            fields.num("PosY").unwrap_or(pos[1]),
        ];
    }
    if ctx.looks {
        let offset = w.get("positionOffset");
        for (axis, (field, own)) in [("PosXOffset", "x"), ("PosYOffset", "y")]
            .iter()
            .enumerate()
        {
            pos[axis] += fields
                .num(field)
                .unwrap_or_else(|| num(offset.and_then(|o| o.get(own))));
        }
    }
    o.insert("pos".into(), json!(pos));
    // the list is already in painting order
    o.insert("layer".into(), json!(0));
    let turn = fields
        .num("OrientationZ")
        .unwrap_or_else(|| num(w.get("orientation").and_then(|o| o.get("z"))));
    if turn != 0.0 {
        o.insert("rot".into(), json!(turn));
    }
    // alpha is inherited from the widgets around
    let inherited = usize::try_from(parent)
        .ok()
        .filter(|_| flag(w.get("inheritsAlpha"), true))
        .and_then(|p| out.get(p))
        .and_then(|p: &Json| p["alpha"].as_f64());
    let alpha = fields
        .num("Alpha")
        .unwrap_or_else(|| w.get("alpha").and_then(Value::as_f64).unwrap_or(1.0));
    o.insert("alpha".into(), json!(alpha * inherited.unwrap_or(1.0)));
    if let Some(Flash {
        duration,
        alternate,
        keys,
    }) = flash
    {
        let alpha = alpha * inherited.unwrap_or(1.0);
        let track: Vec<[f64; 2]> = keys
            .iter()
            .map(|&(at, share)| [at, share * alpha])
            .collect();
        o.insert("anim".into(), json!({"duration": duration, "delay": 0.0, "alternate": alternate, "tracks": {"alpha": track}}));
    }
    o.insert("inLayout".into(), json!(flag(w.get("affectsLayout"), true)));
    o.insert("grow".into(), json!(grow("growProportion")));
    // INFERRED: an item with no flex settings gives up height as a CSS item does; the RSI weapon page only fits its view so.
    // In a row only an item as wide as the whole row does (a list beside its scroll bar): the narrower ones hold texts, which
    // have no other floor here and would be cut.
    let stacked = usize::try_from(parent)
        .ok()
        .and_then(|p| out.get(p))
        .and_then(|p: &Json| p["flex"]["dir"].as_str())
        .is_some_and(|d| d.starts_with(COLUMN));
    let shrink = match &item {
        None if ctx.looks && (stacked || whole_width(&o["w"])) => CSS_SHRINK,
        _ => grow("shrinkProportion"),
    };
    o.insert("shrink".into(), json!(shrink));
    // the place among the items of its box: the screen header puts its name between the two arrows this way
    if let Some(order) = order_of(ctx, w) {
        o.insert("order".into(), json!(order));
    }
    let mut flex = flex
        .as_ref()
        .map_or(Json::Null, |f| flex_json(f, 1.0, ctx.deep_styles));
    if ctx.looks && !flex.is_null() {
        for (field, key) in FLEX_FIELDS {
            if let Some(v) = fields.get(field).and_then(Value::as_str) {
                flex[key] = json!(v);
            }
        }
        for (field, key) in [("FlexColumnSpacing", "col"), ("FlexRowSpacing", "row")] {
            if let Some(v) = fields.num(field) {
                flex[key] = json!(v);
            }
        }
    }
    o.insert("flex".into(), flex);
    o.insert("bg".into(), json!(bg));
    let border = border_json(ctx, w, &fields);
    if !border.is_null() {
        o.insert("border".into(), border);
    }
    if ctx.looks {
        looks_of(ctx, w, &fields, &mut o);
    }
    if ctx.deep_styles {
        foreshorten(w, &mut o);
    }
    let fill = || colour_field(ctx, &fields, "FillColor", w.get("colorStyleOverride"));
    // a plain text keeps its colour, size and string as its own properties, a text field in its component's
    let text_colour = || {
        fill()
            .or_else(|| colour_field(ctx, &fields, "Color", w.get("color")))
            .or_else(|| ctx.palette.get("Base").copied())
    };
    match kind {
        "WidgetCircle" | "WidgetRadialProgressMeter" => {
            let meter = kind == "WidgetRadialProgressMeter";
            let number = |field: &str, own: &str, or: f64| {
                fields
                    .num(field)
                    .unwrap_or_else(|| w.get(own).and_then(Value::as_f64).unwrap_or(or))
            };
            let paint = |flag_field: &str, own: &str, field: &str, colour: &str| {
                (meter || on(flag_field, flag(w.get(own), false)))
                    .then(|| colour_field(ctx, &fields, field, w.get(colour)))
                    .flatten()
            };
            // a meter's value is its component's first parameter
            let progress = if meter {
                fields
                    .num("ParamInput0")
                    .unwrap_or_else(|| number("Progress", "progress", 1.0))
            } else {
                number("Progress", "progress", 1.0)
            };
            let stroke = paint("DoStroke", "doStroke", "StrokeColor", "strokeColor")
                .or_else(|| meter.then(|| ctx.palette.get("Base").copied()).flatten());
            o.insert(
                "circle".into(),
                json!({"fill": paint("DoFill", "doFill", "FillColor", "fillColor").filter(|_| !meter), "stroke": stroke,
                    "width": number("StrokeWidth", "strokeWidth", METER_STROKE), "start": number("StartAngle", "startAngle", 0.0), "progress": progress,
                    "segments": number("Segments", "segments", 1.0), "gap": number("GapAngle", "gapAngle", 0.0), "flip": on("Flip", flag(w.get("flip"), false))}),
            );
        }
        "WidgetTextField" | "WidgetText" => {
            let label = label_json(ctx, w, &fields);
            if !label.is_null() {
                o.insert("label".into(), label);
                o.insert("color".into(), json!(text_colour()));
                let written = |field: &str, own: &str| {
                    fields
                        .get(field)
                        .filter(|_| ctx.looks)
                        .and_then(Value::as_str)
                        .unwrap_or_else(|| text(w.get(own)))
                        .to_string()
                };
                o.insert(
                    "textAlign".into(),
                    json!(written("HorizontalAlignment", "textAlignment")),
                );
                let style = fields
                    .get("FontStyle")
                    .filter(|_| ctx.looks)
                    .or_else(|| w.get("fontStyle"))
                    .and_then(|f| ctx.record(f));
                // the file the record paints with names the face (its own name can ask for a weight the fonts do not have)
                let painted = style.filter(|_| ctx.looks).and_then(|r| {
                    let record = ctx.record_value(r, 0);
                    let file = text(record.get("paintFile")).rsplit('/').next()?;
                    let face = file.split('.').next().filter(|f| !f.is_empty())?;
                    Some(face.to_string())
                });
                let mut font = painted
                    .unwrap_or_else(|| style.map_or_else(String::new, |r| ctx.short_name(r)));
                // a family's plain face goes by the family's name alone
                if ctx.looks {
                    if let Some(family) = PLAIN_FACE.iter().find_map(|s| font.strip_suffix(s)) {
                        font = family.to_string();
                    }
                }
                o.insert("font".into(), json!(font));
                // the record of a font says how much of the asked size it is written at (INFERRED: what `scaleModifier` does)
                let scale = style
                    .filter(|_| ctx.looks)
                    .and_then(|r| {
                        ctx.record_value(r, 0)
                            .get("scaleModifier")
                            .and_then(Value::as_f64)
                    })
                    .filter(|&s| s > 0.0)
                    .unwrap_or(1.0);
                if ctx.looks {
                    let valign = written("VerticalAlignment", "verticalTextAlignment");
                    if !valign.is_empty() {
                        o.insert("textValign".into(), json!(valign));
                    }
                    for (field, own, key) in [
                        ("LetterSpacing", "letterSpacing", "spacing"),
                        ("LineSpacing", "lineSpacing", "leading"),
                    ] {
                        let v = fields
                            .num(field)
                            .or_else(|| w.get(own).and_then(Value::as_f64))
                            .unwrap_or(0.0);
                        if v != 0.0 {
                            o.insert(key.into(), json!(v));
                        }
                    }
                }
                let heading = text(w.get("labelProperties").and_then(|p| p.get("style")));
                let px = fields
                    .num("FontSize")
                    .or_else(|| w.get("fontSize").and_then(Value::as_f64))
                    .filter(|&px| {
                        px > 0.0 && !on("AutoFontSize", flag(w.get("autoFontSize"), false))
                    });
                let px = px.unwrap_or_else(|| {
                    HEADING_PX
                        .iter()
                        .find(|(h, _)| *h == heading)
                        .map_or(DEFAULT_TEXT_PX, |(_, px)| *px)
                });
                o.insert("size".into(), json!(px * scale));
            }
        }
        k if PICTURE_KINDS.contains(&k)
            || (ctx.svg_fills && k == "DisplayWidget" && fills_with_picture(w)) =>
        {
            // a custom shape names its picture itself, other widgets in their fill
            let svg_fill = if text(w.get("svgPath")).is_empty() {
                w.get("svgFill")
            } else {
                Some(w)
            };
            let svg = fields
                .get("SvgPath")
                .and_then(Value::as_str)
                .unwrap_or_else(|| text(svg_fill.and_then(|s| s.get("svgPath"))));
            // a style can give an icon its picture through the component's first parameter
            let icon = fields
                .get(STYLE_PICTURE_FIELD)
                .and_then(Value::as_str)
                .filter(|p| p.ends_with(".svg"));
            let custom = w
                .get("iconProperties")
                .map_or("", |p| text(p.get("customIcon")));
            let path = [
                icon.unwrap_or(""),
                svg,
                custom,
                fields
                    .get("ImagePath")
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| text(w.get("imagePath"))),
            ]
            .into_iter()
            .find(|p| !p.is_empty())
            .map(str::to_string)
            .or_else(|| (ctx.looks && kind == "WidgetIcon").then(|| preset_icon(w))?);
            if ctx.looks
                && kind == "WidgetIcon"
                && path.as_deref().is_some_and(|p| p.starts_with(PRESET_ICONS))
            {
                // a preset's picture has no colour of its own: white unless a style colours it (INFERRED)
                o.insert(
                    "color".into(),
                    fill().map_or_else(|| json!(PLAIN_ICON), |c| json!(c)),
                );
            }
            if let Some(path) = path.as_deref() {
                o.insert("image".into(), json!(path));
                let overlay = on(
                    "EnableColorOverlay",
                    svg_fill.is_some_and(|s| flag(s.get("enableColorOverlay"), false)),
                );
                if path.to_ascii_lowercase().ends_with(".svg") {
                    if let Some(c) = fill()
                        .or_else(|| {
                            colour_field(
                                ctx,
                                &fields,
                                "StrokeColor",
                                svg_fill.and_then(|s| s.get("color")),
                            )
                        })
                        .filter(|_| overlay)
                    {
                        o.insert("color".into(), json!(c));
                    }
                    // a vector picture keeps its shape unless the widget asks it to fill the box
                    let scaling = fields
                        .get("SvgScalingBehavior")
                        .and_then(Value::as_str)
                        .unwrap_or_else(|| text(svg_fill.and_then(|s| s.get("scalingBehavior"))));
                    o.insert("contain".into(), json!(scaling == "Contain"));
                    let flip = |field: &str, own: &str| {
                        on(field, svg_fill.is_some_and(|s| flag(s.get(own), false)))
                    };
                    o.insert(
                        "flip".into(),
                        json!([
                            flip("SvgFlipHorizontal", "flipHorizontal"),
                            flip("SvgFlipVertical", "flipVertical")
                        ]),
                    );
                } else {
                    // a picture is multiplied by the colour a style gives it
                    if let Some(c) = fill() {
                        o.insert("tint".into(), json!(c));
                    }
                    if ctx.looks {
                        let scaling = fields
                            .get("ImageScalingBehavior")
                            .and_then(Value::as_str)
                            .unwrap_or_else(|| text(w.get("imageScalingMethod")));
                        if scaling == "Contain" {
                            o.insert("contain".into(), json!(true));
                        }
                        let flip = [
                            ("ImageFlipHorizontal", "flipH"),
                            ("ImageFlipVertical", "flipV"),
                        ]
                        .map(|(field, own)| on(field, flag(w.get(own), false)));
                        if flip.contains(&true) {
                            o.insert("flip".into(), json!(flip));
                        }
                    }
                }
            }
        }
        k if ctx.looks
            && k != RUNTIME_IMAGE_KIND
            && text(w.get("rendererType")) == PRIMITIVE_RENDERER =>
        {
            primitive_picture(w, &fields, &mut o);
        }
        k if ctx.inventory && k.starts_with(BUTTON_KIND) => {
            let label = label_json(ctx, w, &fields);
            if !label.is_null() {
                o.insert("label".into(), label);
            }
        }
        _ => {}
    }
    let at = out.len() as i64;
    out.push(Json::Object(o));

    let mut inside: Vec<Sel> = around.to_vec();
    inside.push(sel);
    for &k in tree.kids.get(&Some(n)).map_or(&[][..], Vec::as_slice) {
        widget(ctx, tree, k, None, at, &inside, sc, depth, out);
    }
    // a list draws the widget it copies once per element, each with the variables of its element
    if kind == LIST_KIND && depth < MAX_DEPTH {
        if let Some(&target) = pointer(w.get("target")).and_then(|p| tree.pos.get(&p)) {
            // a list is named by the canvas or by a binding
            let array = fields
                .get("VariableInput0")
                .and_then(Value::as_str)
                .filter(|a| ctx.deep_styles && !a.is_empty())
                .unwrap_or_else(|| text(w.get("arrayVariable")))
                .to_lowercase();
            let array = array
                .strip_prefix('/')
                .map_or_else(|| format!("{}{array}", sc.ns), str::to_string);
            let count = ctx
                .vars
                .get(&array)
                .map_or(0.0, Var::num)
                .clamp(0.0, MAX_LIST_ITEMS as f64) as usize;
            for i in 0..count {
                let ns = format!("{array}/[{i:04}]/");
                widget(
                    ctx,
                    tree,
                    target,
                    Some(i),
                    at,
                    &inside,
                    Scope {
                        params: sc.params,
                        ns: &ns,
                        over: sc.over,
                    },
                    depth + 1,
                    out,
                );
            }
        }
    }
    // a clone draws the widget it copies, with that one's children
    if kind == "WidgetClone" && depth < MAX_DEPTH {
        if let Some(&target) = pointer(w.get("target")).and_then(|p| tree.pos.get(&p)) {
            // the copy reads the variables of its own element, and takes what the clone writes over it
            let ns = namespace(sc.ns, text(w.get("urlPostfix")));
            let over: Vec<Value> = list(w, "modifiers").iter().map(|m| ctx.follow(m)).collect();
            let first = out.len();
            let copy = Scope {
                params: sc.params,
                ns: &ns,
                over: &over,
            };
            widget(ctx, tree, target, nth, at, &inside, copy, depth + 1, out);
            // the copy stands where the clone does among the items around
            if let (Some(order), Some(made)) = (order_of(ctx, w), out.get_mut(first)) {
                made["order"] = json!(order);
            }
        }
    }
    if kind == "WidgetCanvas"
        && depth < MAX_DEPTH
        && on("Instantiated", flag(w.get("instantiated"), true))
    {
        let reference = fields.get(RECORD_REF_FIELD).or_else(|| w.get("canvas"));
        let slot = || {
            let name = text(w.get("name")).to_lowercase();
            let canvas = ctx.vars.get(&format!("{SLOT_PREFIX}{name}"))?;
            ctx.record(&Value::Str(canvas.text()))
        };
        if let Some(child) = reference.and_then(|r| ctx.record(r)).or_else(slot) {
            // the parameters the canvas widget hands down, by slot
            let mut handed: Vec<Slot> = vec![];
            let mut hand = |field: &str, value: Var, given: bool| {
                if let Some(slot) = field
                    .strip_prefix(PARAM_PREFIX)
                    .and_then(|s| s.parse::<usize>().ok())
                    .filter(|&s| s < PARAM_SLOTS)
                {
                    if handed.len() <= slot {
                        handed.resize(slot + 1, vec![]);
                    }
                    // a slot holds one value of each type: the later of the same type wins
                    handed[slot].retain(|(v, _)| {
                        std::mem::discriminant(v) != std::mem::discriminant(&value)
                    });
                    handed[slot].push((value, given));
                }
            };
            // the values the widget itself gives, and over them what its bindings write
            let mut own: Vec<Value> = list(w, "paramInputValues")
                .iter()
                .map(|g| ctx.follow(g))
                .collect();
            // a slot keeps one number: where the canvas gives a whole number and a number under one name, the number is read (the
            // equipment slots give their place so, beside which side their tooltip opens on)
            if ctx.library_rows {
                own.sort_by_key(|g| struct_of(g).ends_with(NUMBER_INPUT));
            }
            for given in &own {
                if let Some(value) = given.get("value") {
                    hand(text(given.get("parameter")), var_of(value), true);
                }
            }
            // and what the styles give: a shield face that lies across is told so by its place in the list
            for (field, value) in &fields.values {
                if field.starts_with(PARAM_PREFIX) {
                    hand(field, var_of(value), true);
                }
            }
            for (field, value, given) in &bound {
                hand(field, value.clone(), *given);
            }
            // what the game's code hands the canvas of one element of a list, given as a variable of the element
            if !sc.ns.is_empty() {
                if let Some(v) = ctx.vars.get(&format!("{}{ELEMENT_PARAM}", sc.ns)) {
                    hand(FIRST_PARAM, v.clone(), true);
                }
            }
            // the nested canvas fills the widget's box
            let ns = namespace(sc.ns, text(w.get("urlPostfix")));
            let root = Place {
                parent: at,
                around: &inside,
                params: &handed,
                ns: &ns,
                inherited: if ctx.deep_styles || ctx.looks {
                    &tree.entries
                } else {
                    &[]
                },
            };
            expand(ctx, child, &root, depth + 1, out);
        }
    }
}

/// The widgets of the canvas `rec` drawn on a canvas of its own.
pub fn flatten(ctx: &Ctx, rec: usize) -> Vec<Json> {
    let mut out = vec![];
    expand(
        ctx,
        rec,
        &Place {
            parent: -1,
            around: &[],
            params: &[],
            ns: "",
            inherited: &[],
        },
        0,
        &mut out,
    );
    out
}

/// The picture the style `entry` of the canvas named `canvas` hands to a component, for a part the scene does not hold.
pub(crate) fn style_picture(ctx: &Ctx, canvas: &str, entry: &str) -> Option<String> {
    let found = style_modifier(ctx, canvas, entry, STYLE_PICTURE_FIELD)?;
    found.get("value")?.as_str().map(str::to_string)
}

/// The number the style `entry` of the canvas named `canvas` writes to `field`.
pub(crate) fn style_number(ctx: &Ctx, canvas: &str, entry: &str, field: &str) -> Option<f64> {
    style_modifier(ctx, canvas, entry, field)?
        .get("value")?
        .as_f64()
}

/// The last modifier of `field` in the style entries named `entry` of the canvas named `canvas`.
fn style_modifier(ctx: &Ctx, canvas: &str, entry: &str, field: &str) -> Option<Value> {
    let canvas = ctx.record_value(*ctx.d.find_records(canvas, true).first()?, CANVAS_DEPTH);
    let styles = ctx.style_entries(&canvas);
    let mut modifiers = styles
        .iter()
        .filter(|e| text(e.get("name")) == entry)
        .flat_map(|e| list(e, "modifiers"));
    modifiers.rfind(|m| text(m.get("field")) == field).cloned()
}

/// The field by which a style gives a component its picture.
const STYLE_PICTURE_FIELD: &str = "ParamInput0";

/// The picture of a flattened canvas as the JSON of `bbcanvas::canvas_json`: `class` names what was asked for, `canvas` the record
/// (its last part is told) and `brand` the style; the palette colour named `without` is left out.
pub(crate) fn doc_json(
    ctx: &Ctx,
    class: &str,
    canvas: &str,
    brand: &str,
    size: [f64; 2],
    widgets: Vec<Json>,
    without: &str,
) -> Json {
    let colours: Map<String, Json> = PALETTE_ORDER
        .iter()
        .filter(|n| **n != without)
        .filter_map(|n| ctx.palette.get(n).map(|c| (n.to_string(), json!(c))))
        .collect();
    json!({
        "class": class,
        "canvas": canvas.rsplit('.').next().unwrap_or(""),
        "w": size[0],
        "h": size[1],
        "brand": brand,
        "brandInferred": true,
        "palette": colours,
        "widgets": widgets,
    })
}

/// The palette of a style record, by `PALETTE_ORDER` name.
pub fn palette(d: &Dcb, style: &str) -> HashMap<&'static str, Rgba> {
    let Some(rec) = d.find_records(style, true).first().copied() else {
        return HashMap::new();
    };
    let Some(data) = d.record(rec).ok().and_then(|r| d.record_data(&r, 3).ok()) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for (name, c) in PALETTE_ORDER.iter().zip(list(&data, "colorStyles")) {
        let col = c.get("color");
        let ch = |k: &str| {
            col.and_then(|o| o.get(k))
                .and_then(Value::as_f64)
                .unwrap_or(255.0)
        };
        out.insert(*name, [ch("r"), ch("g"), ch("b"), ch("a") / 255.0]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(name: &str, fields: Vec<(&str, Value)>) -> Value {
        Value::Obj(p4k_formats::dcb::Obj {
            struct_name: name.into(),
            fields: fields
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        })
    }

    #[test]
    fn a_list_element_knows_its_place() {
        assert_eq!(element_index("a/b/[0002]/"), Some(2));
        assert_eq!(element_index("a/[0001]/clone/"), None);
        assert_eq!(element_index(""), None);
    }

    #[test]
    fn only_a_size_of_the_whole_box_is_the_whole_width() {
        let size = |m: &str, v: f64| json!({"m": m, "v": v});
        assert!(whole_width(&size("Percent", 1.0)));
        assert!(whole_width(&size("Percent", 1.02)));
        assert!(!whole_width(&size("Percent", 0.4)));
        assert!(!whole_width(&size("Fixed", 100.0)));
    }

    #[test]
    fn a_preset_icon_names_its_picture_and_a_hidden_or_bare_one_none() {
        let icon = |show: bool, preset: &str| {
            let p = obj(
                "BuildingBlocks_IconProperties",
                vec![
                    ("show", Value::Bool(show)),
                    ("iconPreset", Value::Str(preset.into())),
                ],
            );
            preset_icon(&obj(
                "BuildingBlocks_WidgetIcon",
                vec![("iconProperties", p)],
            ))
        };
        assert_eq!(
            icon(true, "ArrowCaratLeft"),
            Some(format!("{PRESET_ICONS}arrow_carat_left.svg"))
        );
        assert_eq!(icon(false, "ArrowCaratLeft"), None);
        assert_eq!(icon(true, "None"), None);
    }

    #[test]
    fn a_bound_share_above_the_whole_is_told_apart() {
        let height = |value: f64, behaviour: &str| {
            let h = obj(
                "Size",
                vec![
                    ("value", Value::Float(value)),
                    ("behavior", Value::Str(behaviour.into())),
                ],
            );
            obj(
                "Widget",
                vec![("sizing", obj("Sizing", vec![("height", h)]))],
            )
        };
        assert!(!share_fits(&height(0.0625, "Percent"), &Value::Float(7.0)));
        assert!(share_fits(&height(0.0625, "Percent"), &Value::Float(0.25)));
        assert!(share_fits(&height(30.0, "Fixed"), &Value::Float(60.0)));
        assert!(share_fits(&height(2.0, "Percent"), &Value::Float(3.0)));
    }

    #[test]
    fn a_switch_on_a_text_gives_its_case_or_the_default_for_the_head_up_display_only() {
        let d = crate::bbcanvas::tests::empty_dcb();
        let pair = obj(
            "BuildingBlocks_StringStringPair",
            vec![
                ("first", Value::Str("Test_Pen".into())),
                ("second", Value::Str("pen.svg".into())),
            ],
        );
        let node = |name: &str| {
            let input = obj(
                "BuildingBlocks_BindingsStringVariable",
                vec![("binding", Value::Str(name.into()))],
            );
            obj(
                "BuildingBlocks_BindingsStringFromStringSwitch",
                vec![
                    ("input", input),
                    ("values", Value::List(vec![pair.clone()])),
                    ("defaultValue", Value::Str("none.svg".into())),
                ],
            )
        };
        let loc: TextOf = &|_| None;
        let vars = HashMap::from([("kind".to_string(), Var::Str("test_pen".into()))]);
        let mut ctx = Ctx {
            d: &d,
            loc,
            brand: String::new(),
            palette: HashMap::new(),
            vars,
            aspect: 1.0,
            deep_styles: true,
            looks: false,
            library_rows: false,
            inventory: false,
            svg_fills: false,
        };
        let sc = Scope {
            params: &[],
            ns: "",
            over: &[],
        };
        assert_eq!(
            ctx.eval(&node("kind"), sc, 0),
            Some(Var::Str("pen.svg".into()))
        );
        assert_eq!(
            ctx.eval(&node("other"), sc, 0),
            Some(Var::Str("none.svg".into()))
        );
        ctx.deep_styles = false;
        assert_eq!(ctx.eval(&node("kind"), sc, 0), None);
    }

    #[test]
    fn a_clone_writes_over_its_target_and_stands_in_its_own_order() {
        let text = |v: &str| Value::Str(v.into());
        let target = obj(
            "BuildingBlocks_WidgetTextField",
            vec![("name", text("text_Test"))],
        );
        let written = obj(
            "BuildingBlocks_FieldModifierLocalization",
            vec![
                ("field", text("ParamInput0")),
                ("value", text("@test_word")),
            ],
        );
        let pair = obj(
            "BuildingBlocks_FieldModifierPair",
            vec![("target", target.clone()), ("modifier", written)],
        );
        let clone = obj(
            "BuildingBlocks_WidgetClone",
            vec![
                ("target", Value::Weak(1, 0)),
                ("modifiers", Value::List(vec![pair])),
                (
                    "layoutItemCommon",
                    obj("Item", vec![("order", Value::Float(3.0))]),
                ),
            ],
        );
        let d = crate::bbcanvas::tests::empty_dcb();
        let loc: TextOf = &|key| Some([key.to_string(), key.to_string()]);
        let ctx = Ctx {
            d: &d,
            loc,
            brand: String::new(),
            palette: HashMap::new(),
            vars: HashMap::new(),
            aspect: 1.0,
            deep_styles: false,
            looks: false,
            library_rows: false,
            inventory: false,
            svg_fills: false,
        };
        let scene = [clone, target];
        let tree = Tree {
            scene: &scene,
            kids: HashMap::new(),
            ops: HashMap::new(),
            entries: vec![],
            pos: HashMap::from([((1, 0), 1)]),
        };
        let sc = Scope {
            params: &[],
            ns: "",
            over: &[],
        };
        let mut out = vec![];
        widget(&ctx, &tree, 0, None, -1, &[], sc, 0, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1]["order"], json!(3.0));
        assert_eq!(out[1]["label"]["key"], json!("@test_word"));
    }

    #[test]
    fn a_condition_counts_the_elements_of_a_list() {
        let d = crate::bbcanvas::tests::empty_dcb();
        let ctx = Ctx {
            d: &d,
            loc: &|_| None,
            brand: String::new(),
            palette: HashMap::new(),
            vars: HashMap::new(),
            aspect: 1.0,
            deep_styles: false,
            looks: true,
            library_rows: false,
            inventory: false,
            svg_fills: false,
        };
        let second = obj(
            "BuildingBlocks_StyleSelectorConditionCount",
            vec![
                ("type", Value::Str(COUNT_FIRST.into())),
                ("count", Value::Int(1)),
                ("offset", Value::Int(1)),
            ],
        );
        let at = |nth| Sel {
            nth,
            ..Sel::default()
        };
        assert!(ctx.holds(&second, &at(Some(1)), &[]));
        for other in [Some(0), Some(2), None] {
            assert!(!ctx.holds(&second, &at(other), &[]), "{other:?}");
        }
    }

    #[test]
    fn a_number_is_switched_by_a_whole_number() {
        let d = crate::bbcanvas::tests::empty_dcb();
        let ctx = Ctx {
            d: &d,
            loc: &|_| None,
            brand: String::new(),
            palette: HashMap::new(),
            vars: HashMap::from([("across".to_string(), Var::Num(1.0))]),
            aspect: 1.0,
            deep_styles: false,
            looks: true,
            library_rows: false,
            inventory: false,
            svg_fills: false,
        };
        let node = obj(
            "BuildingBlocks_BindingsNumberFromIntegerSwitch",
            vec![
                (
                    "input",
                    obj(
                        "BuildingBlocks_BindingsIntegerVariable",
                        vec![("binding", Value::Str("across".into()))],
                    ),
                ),
                (
                    "values",
                    Value::List(vec![obj(
                        "BuildingBlocks_IntegerNumberPair",
                        vec![("first", Value::Int(1)), ("second", Value::Float(335.0))],
                    )]),
                ),
                ("defaultValue", Value::Float(135.0)),
            ],
        );
        let sc = Scope {
            params: &[],
            ns: "",
            over: &[],
        };
        assert_eq!(ctx.eval(&node, sc, 0), Some(Var::Num(335.0)));
    }

    #[test]
    fn a_looping_fade_flashes_and_one_that_ends_does_not() {
        let d = crate::bbcanvas::tests::empty_dcb();
        let ctx = Ctx {
            d: &d,
            loc: &|_| None,
            brand: String::new(),
            palette: HashMap::new(),
            vars: HashMap::new(),
            aspect: 1.0,
            deep_styles: true,
            looks: false,
            library_rows: false,
            inventory: false,
            svg_fills: false,
        };
        let frame = |at: f64, field: &str, value: Value| {
            let key = if field == "FillColor" {
                "color"
            } else {
                "value"
            };
            let modifier = obj("M", vec![("field", Value::Str(field.into())), (key, value)]);
            obj(
                "K",
                vec![
                    ("percent", Value::Float(at)),
                    (
                        "modifiers",
                        Value::List(vec![obj("T", vec![("modifier", modifier)])]),
                    ),
                ],
            )
        };
        let animation = |looping: bool, direction: &str, frames: Vec<Value>| {
            let value = obj(
                "A",
                vec![
                    ("loopIndefinitely", Value::Bool(looping)),
                    ("duration", Value::Float(0.5)),
                    ("direction", Value::Str(direction.into())),
                    (
                        "animationTimeline",
                        obj("L", vec![("keyframes", Value::List(frames))]),
                    ),
                ],
            );
            obj(
                "BuildingBlocks_FieldModifierAnimation",
                vec![("value", value)],
            )
        };
        let fade = vec![
            frame(0.0, "Alpha", Value::Float(0.0)),
            frame(1.0, "Alpha", Value::Float(1.0)),
        ];
        assert_eq!(
            ctx.flash(&animation(true, "Alternate", fade.clone())),
            Some(Flash {
                duration: 0.5,
                alternate: true,
                keys: vec![(0.0, 0.0), (1.0, 1.0)]
            })
        );
        assert_eq!(
            ctx.flash(&animation(true, "Reverse", fade.clone())),
            Some(Flash {
                duration: 0.5,
                alternate: false,
                keys: vec![(0.0, 1.0), (1.0, 0.0)]
            })
        );
        assert_eq!(ctx.flash(&animation(false, "Alternate", fade)), None);
        let colour = obj(
            "C",
            vec![("color", obj("Rgba", vec![("a", Value::UInt(51))]))],
        );
        assert_eq!(
            ctx.flash(&animation(
                true,
                "Forward",
                vec![frame(0.0, "FillColor", colour)]
            )),
            Some(Flash {
                duration: 0.5,
                alternate: false,
                keys: vec![(0.0, 0.2)]
            })
        );
        assert_eq!(
            ctx.flash(&animation(
                true,
                "Forward",
                vec![frame(0.0, "SvgPlayhead", Value::Float(1.0))]
            )),
            None
        );
    }

    #[test]
    fn a_widget_waits_only_for_tags_its_states_can_give() {
        let set = |t: &[&str]| t.iter().map(|t| t.to_string()).collect::<HashSet<_>>();
        let tags = ["root".to_string(), "low".to_string()];
        assert!(may_come_to(&tags, &set(&["root"]), &set(&["low"])));
        assert!(!may_come_to(&tags, &set(&["root"]), &set(&["cast"])));
        assert!(!may_come_to(&tags, &set(&["other"]), &set(&["low"])));
    }

    #[test]
    fn brand_prefers_the_exact_style_then_the_newest_variant() {
        let names = [
            "S_RSI_HUD_2025",
            "S_DRAK_HUD_G",
            "S_DRAK_HUD",
            "S_ORIG_HUD_2024",
            "S_ORIG_HUD_2026",
        ];
        assert_eq!(brand_among("S_DRAK_HUD", &names), Some(2));
        assert_eq!(brand_among("S_ORIG_HUD", &names), Some(4));
        assert_eq!(brand_among("S_RSI_HUD", &names), Some(0));
        assert_eq!(brand_among("S_MRAI_HUD", &names), None);
        assert_eq!(brand_among("", &names), None);
    }

    #[test]
    fn sizes_take_a_style_over_the_canvas() {
        let w = obj(
            "S",
            vec![
                ("value", Value::Float(0.5)),
                ("behavior", Value::Str("Percent".into())),
            ],
        );
        assert_eq!(
            size_json(Some(&w), None, None),
            json!({"v": 0.5, "m": "Percent"})
        );
        assert_eq!(
            size_json(Some(&w), Some(0.25), None),
            json!({"v": 0.25, "m": "Percent"})
        );
        assert_eq!(
            size_json(Some(&w), Some(48.0), Some("Fixed")),
            json!({"v": 48.0, "m": "Fixed"}),
            "a style says how its number is meant"
        );
    }

    #[test]
    fn tags_read_from_references_and_names() {
        assert_eq!(
            tag_id(&Value::Ref(1, "ab-cd".into())).as_deref(),
            Some("ab-cd")
        );
        assert_eq!(
            tag_id(&Value::Str("Tag.ab-cd".into())).as_deref(),
            Some("ab-cd")
        );
        assert_eq!(tag_id(&Value::Ref(NULL_INDEX, "x".into())), None);
        assert_eq!(tag_id(&Value::Str("null".into())), None);
    }

    #[test]
    fn a_parameter_slot_is_read_by_type() {
        let slot = [(Var::Num(5.0), false), (Var::Bool(true), true)];
        assert_eq!(
            parameter(&slot, "NumberComponentParameter"),
            Some((Var::Num(5.0), false))
        );
        assert_eq!(
            parameter(&slot, "BooleanComponentParameter"),
            Some((Var::Bool(true), true))
        );
        assert_eq!(
            parameter(&slot, "StringComponentParameter"),
            Some((Var::Bool(true), true))
        );
        assert_eq!(parameter(&[], "BooleanComponentParameter"), None);
    }

    #[test]
    fn numbers_are_written_as_the_binding_asks() {
        assert_eq!(number_text(36.5, 1, 0, false), "36.5");
        assert_eq!(number_text(36.0, 1, 0, false), "36");
        assert_eq!(number_text(36.0, 1, 0, true), "36.0");
        assert_eq!(number_text(-7.0, 0, 3, false), "-007");
    }

    #[test]
    fn a_sizing_constant_is_no_measurement() {
        assert!(sizes_layout("_pipheight") && sizes_layout("a/_pipspacing"));
        assert!(!sizes_layout("health/ratio") && !sizes_layout("a_b"));
    }

    #[test]
    fn a_variable_is_under_the_namespace_of_its_canvas_unless_absolute() {
        let node = |name: &str, inherits: bool| {
            obj(
                "N",
                vec![
                    ("binding", Value::Str(name.into())),
                    ("inheritsNamespace", Value::Bool(inherits)),
                ],
            )
        };
        let ns = namespace(&namespace("", "/stateattributes/[0007]"), "");
        assert_eq!(ns, "stateattributes/[0007]/");
        assert_eq!(
            variable_name(&node("MainState", true), &ns),
            "stateattributes/[0007]/mainstate"
        );
        assert_eq!(variable_name(&node("MainState", false), &ns), "mainstate");
        assert_eq!(
            variable_name(&node("/Visor.IsActive", true), &ns),
            "visor.isactive"
        );
    }

    #[test]
    fn a_leaned_widget_is_foreshortened() {
        let fields = |pairs: &[(&str, f64)]| {
            Value::Obj(p4k_formats::dcb::Obj {
                struct_name: String::new(),
                fields: pairs
                    .iter()
                    .map(|&(k, v)| (k.into(), Value::Float(v)))
                    .collect(),
            })
        };
        let widget = Value::Obj(p4k_formats::dcb::Obj {
            struct_name: String::new(),
            fields: vec![("orientationOffset".into(), fields(&[("x", -60.0)]))],
        });
        let mut o = Map::new();
        foreshorten(&widget, &mut o);
        assert_eq!(o["scale"][0], json!(1.0));
        assert!((o["scale"][1].as_f64().unwrap() - 0.5).abs() < 1e-9);
    }

    #[test]
    fn a_surface_shows_a_part_of_its_texture_or_nothing() {
        assert!(crop_of_a_texture([0.0, 0.0, 1.0, 0.5]));
        assert!(!crop_of_a_texture([0.0, 0.0, 4.0, 1.0]));
        assert!(!crop_of_a_texture([0.0, 0.0, 0.0, 1.0]));
    }
}

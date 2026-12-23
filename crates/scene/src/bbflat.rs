//! A BuildingBlocks canvas flattened to the widget list `bbcanvas` gives a viewer: nested canvases expanded, the style entries of the
//! canvas and of its brand applied, and the bindings evaluated with the values given (everything else at its default).
//!
//! What the data says (CONFIRMED on the records of the ship displays): a canvas names nested canvases (`BuildingBlocks_WidgetCanvas`,
//! or a `CanvasReferenceRecord` set by a binding or a style entry); style entries are conditions on tags, widget types and the widgets
//! around, with field modifiers; a canvas lists the entries it adds per brand style; bindings write variables, component parameters
//! and tags into widget fields.
//!
//! What it does not say, so what is INFERRED here: the order the entry lists apply in (shared default, default, brand, embedded); that
//! entries act only on the widgets of their own canvas, while their conditions see the tags of the widgets around it; that a variable
//! nobody gives is false / 0 / empty; an animation that holds its end (`fillMode` Forward) has ended; which brand style stands for a maker with several.  Widgets the game fills from code (lists,
//! runtime images, copies) are not drawn.

use crate::bbcanvas::{colour_of, Rgba, TextOf, CANVAS_STRUCT_PREFIX, PALETTE_ORDER, PLACEHOLDER_KEY};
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
const PARAM_PREFIX: &str = "ParamInput";
const BINDING_PREFIX: &str = "BuildingBlocks_Bindings";
const CONDITION_PREFIX: &str = "BuildingBlocks_StyleSelectorCondition";
const OPERATION_PREFIX: &str = "BindingsOperation_";
const TAG_FIELDS: [&str; 5] = ["PrimaryStateTag", "SecondaryStateTag", "TertiaryStateTag", "QuarternaryStateTag", "QuinaryStateTag"];
/// The text size of a heading style on a ship display, in canvas units, for a text field the records give no size. INFERRED: the
/// display header's own size entry is 36; the other headings keep the steps between them.
const HEADING_PX: [(&str, f64); 6] = [("Heading1", 36.0), ("Heading2", 32.0), ("Heading3", 28.0), ("Heading4", 24.0), ("Heading5", 21.0), ("Heading6", 18.0)];
const DEFAULT_TEXT_PX: f64 = 20.0;
const ANIMATION_MODIFIER: &str = "FieldModifierAnimation";
const RECORD_REF_FIELD: &str = "CanvasReferenceRecord";

/// The value a binding variable is given (a text, a key or a record name, a flag, a number).
#[derive(Clone, Debug, PartialEq)]
pub enum Var {
    Bool(bool),
    Num(f64),
    Str(String),
}

impl Var {
    fn truthy(&self) -> bool {
        match self {
            Var::Bool(b) => *b,
            Var::Num(n) => *n != 0.0,
            Var::Str(s) => !s.is_empty(),
        }
    }
    fn num(&self) -> f64 {
        match self {
            Var::Bool(b) => f64::from(*b),
            Var::Num(n) => *n,
            Var::Str(_) => 0.0,
        }
    }
    fn text(&self) -> String {
        match self {
            Var::Str(s) => s.clone(),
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
}

/// What a style condition sees of a widget.
#[derive(Clone, Debug, Default, PartialEq)]
struct Sel {
    kind: &'static str,
    tags: HashSet<String>,
}

fn text(v: Option<&Value>) -> &str {
    v.and_then(Value::as_str).unwrap_or("")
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
    fn record(&self, v: &Value) -> Option<usize> {
        match v {
            Value::Ref(i, guid) if *i != NULL_INDEX => (0..self.d.n_rec).find(|&r| self.d.record_guid_bytes(r).is_ok_and(|b| guid_str(b) == *guid)),
            Value::Str(name) if !name.is_empty() && name != "null" => self.d.find_records(name, true).first().copied(),
            _ => None,
        }
    }

    fn record_value(&self, rec: usize, depth: usize) -> Value {
        self.d.record(rec).ok().and_then(|r| self.d.record_data(&r, depth).ok()).unwrap_or(Value::Null)
    }

    fn short_name(&self, rec: usize) -> String {
        self.d.record_name(rec).map(|n| n.rsplit('.').next().unwrap_or("").to_string()).unwrap_or_default()
    }

    // ---- bindings

    fn input(&self, op: &Value, key: &str, params: &[Option<Var>], depth: usize) -> Option<Var> {
        let v = op.get(key)?;
        let node = self.follow(v);
        node.as_obj()?;
        self.eval(&node, params, depth + 1)
    }

    /// The value of a binding node, `None` for a node not read here (the field then keeps what the canvas gives).
    fn eval(&self, node: &Value, params: &[Option<Var>], depth: usize) -> Option<Var> {
        if depth > MAX_DEPTH {
            return None;
        }
        let name = struct_of(node);
        let kind = name.strip_prefix(BINDING_PREFIX).or_else(|| name.strip_prefix(OPERATION_PREFIX))?;
        let variable = || self.vars.get(&text(node.get("binding")).to_lowercase()).cloned();
        let inputs = |key: &str| -> Vec<bool> {
            list(node, key)
                .iter()
                .map(|i| {
                    let n = self.follow(i);
                    self.eval(&n, params, depth + 1).is_some_and(|v| v.truthy())
                })
                .collect()
        };
        Some(match kind {
            "BooleanVariable" => Var::Bool(variable().is_some_and(|v| v.truthy())),
            "IntegerVariable" | "NumberVariable" => Var::Num(variable().map_or(0.0, |v| v.num())),
            "StringVariable" | "LocalizedVariable" => Var::Str(variable().map_or(String::new(), |v| v.text())),
            _ if kind.ends_with("ComponentParameter") => {
                let slot = text(node.get("parameter")).strip_prefix(PARAM_PREFIX).and_then(|n| n.parse::<usize>().ok());
                match slot.and_then(|s| params.get(s).cloned().flatten()) {
                    Some(v) => v,
                    None => match node.get("defaultValue")? {
                        Value::Bool(b) => Var::Bool(*b),
                        Value::Str(s) => Var::Str(s.clone()),
                        v => Var::Num(v.as_f64().unwrap_or(0.0)),
                    },
                }
            }
            "BooleanInvert" => Var::Bool(!self.input(node, "input", params, depth).is_some_and(|v| v.truthy())),
            "BooleanEvaluateAnd" => Var::Bool(inputs("inputs").iter().all(|&b| b)),
            "BooleanEvaluateOr" => Var::Bool(inputs("inputs").iter().any(|&b| b)),
            "BooleanFromStringIsEmpty" => Var::Bool(self.input(node, "input", params, depth).map_or(true, |v| v.text().is_empty())),
            "BooleanFromInteger" => {
                let side = |k: &str| self.input(node, k, params, depth).map_or_else(|| num(node.get("value")), |v| v.num());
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
                let (key, fallback) = if self.input(node, "input", params, depth)?.truthy() { ("inputTrue", "isTrue") } else { ("inputFalse", "isFalse") };
                self.input(node, key, params, depth).unwrap_or_else(|| Var::Num(num(node.get(fallback))))
            }
            "TagFromBoolean" => {
                let key = if self.input(node, "input", params, depth)?.truthy() { "isTrue" } else { "isFalse" };
                Var::Str(node.get(key).and_then(tag_id).unwrap_or_default())
            }
            "TagFromIntegerSwitch" | "LocalizationFromIntegerSwitch" => {
                let at = self.input(node, "input", params, depth).map_or(0.0, |v| v.num());
                // a case is a pair: the number and what it gives
                let hit = list(node, "values").iter().map(|p| self.follow(p)).find(|p| num(p.get("first")) == at).and_then(|p| p.get("second").cloned());
                let v = hit.or_else(|| node.get("defaultValue").cloned())?;
                match (&v, kind) {
                    (Value::Str(key), "LocalizationFromIntegerSwitch") => Var::Str(key.clone()),
                    _ => Var::Str(tag_id(&v).unwrap_or_default()),
                }
            }
            // a number written as text would be a value nobody gave
            "LocalizedFromInteger" | "LocalizedFromNumber" => Var::Str(String::new()),
            _ => return None,
        })
    }

    // ---- styles

    fn holds(&self, cond: &Value, me: &Sel, around: &[Sel]) -> bool {
        let name = struct_of(cond).strip_prefix(CONDITION_PREFIX).unwrap_or("");
        let all = |conds: &[Value], me: &Sel, around: &[Sel]| conds.iter().all(|c| self.holds(&self.follow(c), me, around));
        let tags = |any: bool| {
            let mut wanted = list(cond, "tags").iter().filter_map(tag_id);
            if any {
                wanted.any(|t| me.tags.contains(&t))
            } else {
                wanted.all(|t| me.tags.contains(&t))
            }
        };
        match name {
            "Tag" => cond.get("tag").and_then(tag_id).is_some_and(|t| me.tags.contains(&t)),
            "NotTag" => !cond.get("tag").and_then(tag_id).is_some_and(|t| me.tags.contains(&t)),
            "AllOfTag" => tags(false),
            "AnyOfTag" => tags(true),
            "AllOfCondition" => all(list(cond, "conditions"), me, around),
            "AnyOfCondition" => list(cond, "conditions").iter().any(|c| self.holds(&self.follow(c), me, around)),
            "Type" => text(cond.get("type")) == me.kind,
            "Parent" => around.split_last().is_some_and(|(p, rest)| all(list(cond, "conditions"), p, rest)),
            "Ancestor" => (0..around.len()).rev().any(|i| {
                around.get(i).is_some_and(|a| all(list(cond, "conditions"), a, around.get(..i).unwrap_or(&[])))
            }),
            // conditions on children and on the place among siblings are not read
            _ => false,
        }
    }

    fn matches(&self, entry: &Value, me: &Sel, around: &[Sel]) -> bool {
        list(entry, "conditionsList").iter().any(|l| {
            let l = self.follow(l);
            let conds = list(&l, "conditions");
            !conds.is_empty() && conds.iter().all(|c| self.holds(&self.follow(c), me, around))
        })
    }

    /// The values an animation holds after it ended: those of its last keyframe, none for one that loops or does not hold.
    fn end_values(&self, modifier: &Value) -> Vec<(String, Value)> {
        let Some(a) = modifier.get("value").map(|v| self.follow(v)) else { return Vec::new() };
        if text(a.get("fillMode")) != "Forward" || flag(a.get("loopIndefinitely"), false) {
            return Vec::new();
        }
        let Some(timeline) = a.get("animationTimeline").map(|t| self.follow(t)) else { return Vec::new() };
        let frames: Vec<Value> = list(&timeline, "keyframes").iter().map(|k| self.follow(k)).collect();
        let Some(last) = frames.iter().max_by(|x, y| num(x.get("percent")).total_cmp(&num(y.get("percent")))) else { return Vec::new() };
        list(last, "modifiers")
            .iter()
            .filter_map(|d| {
                let m = self.follow(self.follow(d).get("modifier")?);
                Some((m.get("field")?.as_str()?.to_string(), m.get("value")?.clone()))
            })
            .collect()
    }

    /// The entries of a shared style record.
    fn shared(&self, v: Option<&Value>) -> Vec<Value> {
        v.and_then(|v| self.record(v)).map_or_else(Vec::new, |r| list(&self.record_value(r, DECODE_DEPTH), "entries").iter().map(|e| self.follow(e)).collect())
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
            .filter_map(|b| Some((self.short_name(self.record(self.follow(b).get("brandIdentifier")?)?), b)))
            .collect();
        let names: Vec<&str> = brands.iter().map(|(n, _)| n.as_str()).collect();
        if let Some(pick) = brand_among(&self.brand, &names) {
            out.extend(self.entries_of(brands.get(pick).map(|(_, b)| *b)));
        }
        out.extend(list(canvas, "embeddedStyles").iter().map(|e| self.follow(e)));
        out
    }
}

/// The position of the style a canvas has for the wanted brand: the same name, else the last (newest year) of its variants.
pub fn brand_among(wanted: &str, names: &[&str]) -> Option<usize> {
    if wanted.is_empty() {
        return None;
    }
    let variant = format!("{wanted}_2");
    names.iter().position(|n| *n == wanted).or_else(|| (0..names.len()).filter(|&i| names[i].starts_with(&variant)).max_by_key(|&i| names[i]))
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
    params: &'a [Option<Var>],
}

fn size_json(w: Option<&Value>, over: Option<f64>) -> Json {
    let v = over.unwrap_or_else(|| num(w.and_then(|o| o.get("value"))));
    json!({"v": v, "m": text(w.and_then(|o| o.get("behavior")))})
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

const BORDER_SIDES: [(&str, &str); 4] = [("top", "Top"), ("right", "Right"), ("bottom", "Bottom"), ("left", "Left")];
const BORDER_CORNERS: [(&str, &str); 4] =
    [("topLeftRadius", "TopLeft"), ("topRightRadius", "TopRight"), ("bottomRightRadius", "BottomRight"), ("bottomLeftRadius", "BottomLeft")];

fn border_json(ctx: &Ctx, w: &Value, fields: &Fields) -> Json {
    let b = w.get("border");
    let mut widths = [0.0; 4];
    let mut colour = None;
    for (i, (side, field)) in BORDER_SIDES.iter().enumerate() {
        let own = b.and_then(|b| b.get(side));
        widths[i] = fields.num(&format!("Border{field}Width")).unwrap_or_else(|| num(own.and_then(|s| s.get("width"))));
        if widths[i] > 0.0 && colour.is_none() {
            colour = colour_field(ctx, fields, &format!("BorderColor{field}"), own.and_then(|s| s.get("color")));
        }
    }
    let radius = BORDER_CORNERS.map(|(key, field)| {
        fields.num(&format!("Border{field}Radius")).unwrap_or_else(|| num(b.and_then(|b| b.get(key)).and_then(|c| c.get("radius")).and_then(|r| r.get("value"))))
    });
    if widths.iter().all(|&x| x <= 0.0) && radius.iter().all(|&x| x <= 0.0) {
        return Json::Null;
    }
    // a border with no colour of its own takes the brand's Base (INFERRED)
    json!({"w": widths, "r": radius, "c": colour.or_else(|| ctx.palette.get("Base").copied())})
}

/// The text of a text field: the key a binding wrote (or the canvas gives), in both languages.
fn label_json(ctx: &Ctx, w: &Value, fields: &Fields) -> Json {
    let p = w.get("labelProperties");
    if p.is_some_and(|p| !flag(p.get("show"), true)) {
        return Json::Null;
    }
    let bound = fields.get("ParamInput0").and_then(Value::as_str);
    let key = bound.unwrap_or_else(|| text(p.and_then(|p| p.get("label"))));
    // a bound empty text shows nothing; a placeholder nobody filled shows nothing either
    if key.is_empty() || key == PLACEHOLDER_KEY || key == EMPTY_KEY {
        return Json::Null;
    }
    let Some([en, es]) = (ctx.loc)(key) else { return Json::Null };
    json!({"key": key, "en": en, "es": es, "style": text(p.and_then(|p| p.get("style"))), "upper": text(p.and_then(|p| p.get("caseModifier"))) == "Upper"})
}

/// The widgets another widget copies (a list's or a clone's template): not drawn where they are.
fn templates(scene: &[Value]) -> HashSet<(u32, u32)> {
    scene
        .iter()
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
    let ids: Vec<(u32, u32)> = list(&ctx.record_value(rec, 0), "scene").iter().map(|v| pointer(Some(v)).unwrap_or((NULL_INDEX, 0))).collect();
    let scene = list(&canvas, "scene");
    let skip = templates(scene);
    let entries = ctx.style_entries(&canvas);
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
        v.sort_by(|&a, &b| num(scene[a].get("layer")).total_cmp(&num(scene[b].get("layer"))).then(a.cmp(&b)));
    }
    let tree = Tree { scene, kids, ops, entries };
    for &n in tree.kids.get(&None).map_or(&[][..], Vec::as_slice) {
        widget(ctx, &tree, n, place.parent, place.around, place.params, depth, out);
    }
}

struct Tree<'a> {
    scene: &'a [Value],
    kids: HashMap<Option<usize>, Vec<usize>>,
    ops: HashMap<usize, Vec<&'a Value>>,
    entries: Vec<Value>,
}

#[allow(clippy::too_many_arguments)]
fn widget(ctx: &Ctx, tree: &Tree, n: usize, parent: i64, around: &[Sel], params: &[Option<Var>], depth: usize, out: &mut Vec<Json>) {
    let Some(w) = tree.scene.get(n) else { return };
    let kind = struct_of(w).strip_prefix(CANVAS_STRUCT_PREFIX).unwrap_or("");
    let mut sel = Sel { kind: selector_kind(kind), tags: list(w, "styleTags").iter().filter_map(tag_id).collect() };
    let mut fields = Fields::default();
    let mut bound: Vec<(&str, Var)> = vec![];
    for op in tree.ops.get(&n).into_iter().flatten() {
        let field = text(op.get("field"));
        let Some(value) = op.get("input").map(|i| ctx.follow(i)).and_then(|node| ctx.eval(&node, params, 0)) else { continue };
        if TAG_FIELDS.contains(&field) {
            sel.tags.extend(Some(value.text()).filter(|t| !t.is_empty()));
        } else {
            bound.push((field, value));
        }
    }
    for entry in &tree.entries {
        if !ctx.matches(entry, &sel, around) {
            continue;
        }
        for m in list(entry, "modifiers") {
            let m = ctx.follow(m);
            if struct_of(&m).ends_with(ANIMATION_MODIFIER) {
                // the screen is seen as it is once its animations ended: one that holds its end leaves the last keyframe's values
                for (name, v) in ctx.end_values(&m) {
                    fields.values.insert(name, v);
                }
                continue;
            }
            match m.get("field") {
                Some(Value::Str(name)) => {
                    if let Some(v) = m.get("value") {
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
                    }
                }
                None => {}
            }
        }
    }
    // bindings write over what the styles give
    for (field, value) in &bound {
        let v = match value {
            Var::Bool(b) => Value::Bool(*b),
            Var::Num(x) => Value::Float(*x),
            Var::Str(s) => Value::Str(s.clone()),
        };
        // an empty reference keeps the canvas's own
        if *field == RECORD_REF_FIELD && !value.truthy() {
            continue;
        }
        fields.values.insert((*field).to_string(), v);
    }
    let on = |k: &str, own: bool| fields.get(k).map_or(own, |v| matches!(v, Value::Bool(true)) || v.as_f64().is_some_and(|x| x != 0.0));
    if !on("IsActive", flag(w.get("isActive"), true)) {
        return;
    }

    let sizing = w.get("sizing");
    let pad = w.get("padding");
    let padding = [("top", "PaddingTop"), ("right", "PaddingRight"), ("bottom", "PaddingBottom"), ("left", "PaddingLeft")]
        .map(|(k, f)| fields.num(f).unwrap_or_else(|| num(pad.and_then(|p| p.get(k)))));
    let xy = |own: &str, fx: &str, fy: &str| {
        let o = w.get(own);
        [fields.num(fx).unwrap_or_else(|| num(o.and_then(|o| o.get("x")))), fields.num(fy).unwrap_or_else(|| num(o.and_then(|o| o.get("y"))))]
    };
    let flex = w.get("layoutPolicy").map(|p| ctx.follow(p)).filter(|f| text(f.get("direction")) != "");
    let item = w.get("layoutPolicyItem").map(|i| ctx.follow(i)).filter(|i| i.as_obj().is_some());
    let grow = |k| item.as_ref().map_or(0.0, |i| num(i.get(k)));
    let background = w.get("background");
    // a picture the game renders while it runs has nothing to show, not even its background
    let shows_bg = kind != "WidgetRuntimeImage" && on("EnableBackground", background.is_some_and(|b| flag(b.get("enable"), false))) && text(w.get("rendererType")) != "None";
    let bg = shows_bg.then(|| colour_field(ctx, &fields, "BackgroundColor", background.and_then(|b| b.get("color")))).flatten();
    let mut o = Map::new();
    o.insert("kind".into(), json!(kind));
    o.insert("name".into(), json!(text(w.get("name"))));
    o.insert("parent".into(), json!(parent));
    o.insert("active".into(), json!(true));
    o.insert("w".into(), size_json(sizing.and_then(|s| s.get("width")), fields.num("SizeX")));
    o.insert("h".into(), size_json(sizing.and_then(|s| s.get("height")), fields.num("SizeY")));
    o.insert("pad".into(), json!(padding));
    o.insert("anchor".into(), json!(xy("anchor", "AnchorX", "AnchorY")));
    o.insert("pivot".into(), json!(xy("pivot", "PivotX", "PivotY")));
    o.insert("pos".into(), json!(xy("position", "PositionX", "PositionY")));
    // the list is already in painting order
    o.insert("layer".into(), json!(0));
    // alpha is inherited from the widgets around
    let inherited = usize::try_from(parent).ok().filter(|_| flag(w.get("inheritsAlpha"), true)).and_then(|p| out.get(p)).and_then(|p: &Json| p["alpha"].as_f64());
    let alpha = fields.num("Alpha").unwrap_or_else(|| w.get("alpha").and_then(Value::as_f64).unwrap_or(1.0));
    o.insert("alpha".into(), json!(alpha * inherited.unwrap_or(1.0)));
    o.insert("inLayout".into(), json!(flag(w.get("affectsLayout"), true)));
    o.insert("grow".into(), json!(grow("growProportion")));
    o.insert("shrink".into(), json!(grow("shrinkProportion")));
    o.insert(
        "flex".into(),
        flex.as_ref().map_or(Json::Null, |f| {
            json!({"dir": text(f.get("direction")), "main": text(f.get("axisJustification")), "cross": text(f.get("crossAxisJustification")),
                   "item": text(f.get("itemAlignment")), "col": num(f.get("columnSpacing")), "row": num(f.get("rowSpacing"))})
        }),
    );
    o.insert("bg".into(), json!(bg));
    let border = border_json(ctx, w, &fields);
    if !border.is_null() {
        o.insert("border".into(), border);
    }
    let fill = || colour_field(ctx, &fields, "FillColor", w.get("colorStyleOverride"));
    match kind {
        "WidgetTextField" => {
            let label = label_json(ctx, w, &fields);
            if !label.is_null() {
                o.insert("label".into(), label);
                o.insert("color".into(), json!(fill().or_else(|| ctx.palette.get("Base").copied())));
                o.insert("textAlign".into(), json!(text(w.get("textAlignment"))));
                let heading = text(w.get("labelProperties").and_then(|p| p.get("style")));
                let px = fields.num("FontSize").filter(|_| !on("AutoFontSize", false));
                o.insert("size".into(), json!(px.unwrap_or_else(|| HEADING_PX.iter().find(|(h, _)| *h == heading).map_or(DEFAULT_TEXT_PX, |(_, px)| *px))));
            }
        }
        "WidgetCustomShape" | "WidgetIcon" | "WidgetImage" => {
            let svg_fill = w.get("svgFill");
            let svg = fields.get("SvgPath").and_then(Value::as_str).unwrap_or_else(|| text(svg_fill.and_then(|s| s.get("svgPath"))));
            // a style can give an icon its picture through the component's first parameter
            let icon = fields.get("ParamInput0").and_then(Value::as_str).filter(|p| p.ends_with(".svg"));
            let path = [icon.unwrap_or(""), svg, fields.get("ImagePath").and_then(Value::as_str).unwrap_or_else(|| text(w.get("imagePath")))]
                .into_iter()
                .find(|p| !p.is_empty());
            if let Some(path) = path {
                o.insert("image".into(), json!(path));
                let overlay = on("EnableColorOverlay", svg_fill.is_some_and(|s| flag(s.get("enableColorOverlay"), false)));
                if path.to_ascii_lowercase().ends_with(".svg") {
                    if let Some(c) = fill().or_else(|| colour_field(ctx, &fields, "StrokeColor", svg_fill.and_then(|s| s.get("color")))).filter(|_| overlay) {
                        o.insert("color".into(), json!(c));
                    }
                    // a vector picture keeps its shape unless the widget asks it to fill the box
                    o.insert("contain".into(), json!(text(svg_fill.and_then(|s| s.get("scalingBehavior"))) == "Contain"));
                    let flip = |field: &str, own: &str| on(field, svg_fill.is_some_and(|s| flag(s.get(own), false)));
                    o.insert("flip".into(), json!([flip("SvgFlipHorizontal", "flipHorizontal"), flip("SvgFlipVertical", "flipVertical")]));
                }
            }
        }
        _ => {}
    }
    let at = out.len() as i64;
    out.push(Json::Object(o));

    let mut inside: Vec<Sel> = around.to_vec();
    inside.push(sel);
    for &k in tree.kids.get(&Some(n)).map_or(&[][..], Vec::as_slice) {
        widget(ctx, tree, k, at, &inside, params, depth, out);
    }
    if kind == "WidgetCanvas" && depth < MAX_DEPTH && on("Instantiated", flag(w.get("instantiated"), true)) {
        let reference = fields.get(RECORD_REF_FIELD).or_else(|| w.get("canvas"));
        if let Some(child) = reference.and_then(|r| ctx.record(r)) {
            // the parameters the canvas widget hands down, by slot
            let mut handed: Vec<Option<Var>> = vec![];
            for (field, value) in &bound {
                if let Some(slot) = field.strip_prefix(PARAM_PREFIX).and_then(|s| s.parse::<usize>().ok()).filter(|&s| s < 16) {
                    if handed.len() <= slot {
                        handed.resize(slot + 1, None);
                    }
                    handed[slot] = Some(value.clone());
                }
            }
            // the nested canvas fills the widget's box
            let root = Place { parent: at, around: &inside, params: &handed };
            expand(ctx, child, &root, depth + 1, out);
        }
    }
}

/// The widgets of the canvas `rec` drawn on a canvas of its own.
pub fn flatten(ctx: &Ctx, rec: usize) -> Vec<Json> {
    let mut out = vec![];
    expand(ctx, rec, &Place { parent: -1, around: &[], params: &[] }, 0, &mut out);
    out
}

/// The palette of a style record, by `PALETTE_ORDER` name.
pub fn palette(d: &Dcb, style: &str) -> HashMap<&'static str, Rgba> {
    let Some(rec) = d.find_records(style, true).first().copied() else { return HashMap::new() };
    let Some(data) = d.record(rec).ok().and_then(|r| d.record_data(&r, 3).ok()) else { return HashMap::new() };
    let mut out = HashMap::new();
    for (name, c) in PALETTE_ORDER.iter().zip(list(&data, "colorStyles")) {
        let col = c.get("color");
        let ch = |k: &str| col.and_then(|o| o.get(k)).and_then(Value::as_f64).unwrap_or(255.0);
        out.insert(*name, [ch("r"), ch("g"), ch("b"), ch("a") / 255.0]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(name: &str, fields: Vec<(&str, Value)>) -> Value {
        Value::Obj(p4k_formats::dcb::Obj { struct_name: name.into(), fields: fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect() })
    }

    #[test]
    fn brand_prefers_the_exact_style_then_the_newest_variant() {
        let names = ["S_RSI_HUD_2025", "S_DRAK_HUD_G", "S_DRAK_HUD", "S_ORIG_HUD_2024", "S_ORIG_HUD_2026"];
        assert_eq!(brand_among("S_DRAK_HUD", &names), Some(2));
        assert_eq!(brand_among("S_ORIG_HUD", &names), Some(4));
        assert_eq!(brand_among("S_RSI_HUD", &names), Some(0));
        assert_eq!(brand_among("S_MRAI_HUD", &names), None);
        assert_eq!(brand_among("", &names), None);
    }

    #[test]
    fn sizes_take_a_style_over_the_canvas() {
        let w = obj("S", vec![("value", Value::Float(0.5)), ("behavior", Value::Str("Percent".into()))]);
        assert_eq!(size_json(Some(&w), None), json!({"v": 0.5, "m": "Percent"}));
        assert_eq!(size_json(Some(&w), Some(0.25)), json!({"v": 0.25, "m": "Percent"}));
    }

    #[test]
    fn tags_read_from_references_and_names() {
        assert_eq!(tag_id(&Value::Ref(1, "ab-cd".into())).as_deref(), Some("ab-cd"));
        assert_eq!(tag_id(&Value::Str("Tag.ab-cd".into())).as_deref(), Some("ab-cd"));
        assert_eq!(tag_id(&Value::Ref(NULL_INDEX, "x".into())), None);
        assert_eq!(tag_id(&Value::Str("null".into())), None);
    }
}

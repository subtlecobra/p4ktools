//! The picture of a person's head-up display as data: the widgets of the game's visor layout (`VisorLens_Layout.H_HUD_Layout_V`) in
//! the visor's style, or without a helmet those of its contact lens layout (`H_HUD_Layout_L`), each canvas placed by its
//! `VisorLens_Region`, with the values of a person given and everything else left out.  Drawn: the player status panel, the panel of
//! the thing held and the grenades and consumables, and the visor's heading tape, which is a picture of its own (`hud.compass.<degrees>`).
//!
//! CONFIRMED on the records: the layouts, their regions and widgets, the canvases, its nested canvases, the variables their bindings read (`stateattributes/[n]/...`, one
//! namespace per status widget), the statistic list `ActorStatType` and the thresholds of `ActorStatusComponent.PlayerStatusPU`.
//! INFERRED: which namespace index is which widget (by the widget canvases' order), that a status is shown in the game's alarm
//! colour while its value is inside the threshold range of a condition of the component, the injury levels from the wear
//! thresholds, and the range of the body temperature scale (the temperatures at which cold and heat start to hurt).
//!
//! A display is named by a key `hud.<health>.<temp>.<hunger>.<thirst>.<drug>.<wear>.<change>.<throwables>.<consumables>.<held>` (see
//! [`Readout`], with `.lens` after it for a bare head), so that it can be asked for and kept like any other screen.  A value that is `x` was not given: its widget is not
//! drawn.
//!
//! The panel of held things is the game's own (`HC_HUD_WeaponMain`), which its bindings show only with a weapon in the hand.
//! INFERRED: its variables are filled by game code, so which grenade and consumable it shows as the ones in hand is not known (one
//! of each is shown) and no key binding is written; the list variables are the ones the canvases name (`/throwables`,
//! `/consumables`); the name over it is the localised name of the held item.  Its ammunition and fire modes are not drawn: a capture
//! says how many rounds a magazine had when it was spawned, not how many it has.

use crate::bbcanvas::TextOf;
use crate::bbflat::{both, doc_json, flatten, palette, Ctx, Var};
use p4k_formats::dcb::{Dcb, Value};
use p4k_formats::swffont::{Font, EM};
use serde_json::{json, Map, Value as Json};
use std::collections::HashMap;

/// The start of the key of a head-up display.
pub const KEY_PREFIX: &str = "hud.";
/// The display of a helmet's visor, and the one the contact lens shows a bare head.
const VISOR: Look = Look {
    layout: "VisorLens_Layout.H_HUD_Layout_V",
    brand: "SC_VISOR",
    brands: "SC_VISOR,S_VISR_A",
};
const LENS: Look = Look {
    layout: "VisorLens_Layout.H_HUD_Layout_L",
    brand: "SC_LENS",
    brands: "SC_LENS",
};
const STYLE_PREFIX: &str = "BuildingBlocks_Style.";
/// The last part of the key of a lens display.
const LENS_PART: &str = "lens";
/// The widgets of a layout that are drawn (the game's layouts hold more, which nothing recorded fills), by their canvas.
const PERSON_WIDGETS: [&str; 3] = [
    "BuildingBlocks_Canvas.H_HUD_Widget_V_PlayerStatus",
    "BuildingBlocks_Canvas.H_HUD_Widget_L_PlayerStatus",
    "BuildingBlocks_Canvas.H_HUD_Widget_V_Weapons",
];
/// The heading tape, its key after [`KEY_PREFIX`] (before the whole degrees) and the variable its canvas reads them from.
const COMPASS_WIDGET: &str = "BuildingBlocks_Canvas.H_HUD_Widget_V_Compass";
const COMPASS_PART: &str = "compass.";
const COMPASS_YAW: &str = "compassstrip/yawangle";
const FULL_TURN: u16 = 360;
/// The variable the name of the held item is given under (see `bbflat`).
const HELD_NAME: &str = "helditem/name";
const ITEM_PREFIX: &str = "EntityClassDefinition.";
const ITEM_DEPTH: usize = 8;
const LAYOUT_DEPTH: usize = 6;
/// The column of the held item's panel that game code fills with its ammunition, and the panel's hint for the key of the fire mode.
const WEAPON_CONTENTS: &str = "Weapon Contents";
const FIRE_MODE_HINT: &str = "Keybinding Base";
/// A size that stands for itself, not for a share of what is around.
const FIXED: &str = "Fixed";

/// The layout of a display, the style its palette is in and the brand styles, later ones over earlier ones.
struct Look {
    layout: &'static str,
    brand: &'static str,
    brands: &'static str,
}
/// The palette colour a canvas fills its whole picture with: a head-up display has none.
const BACKDROP: &str = "Background";
const STATUS_RECORD: &str = "ActorStatusComponent.PlayerStatusPU";
const STATUS_DEPTH: usize = 12;
const CANVAS_SIZE: [f64; 2] = [1920.0, 1080.0];
/// The archive file with the game's interface fonts.
pub const FONTS_PATH: &str = "data/ui/fonts/shared/fonts_en.swf";
/// The font of a text the records give none. INFERRED: the one the visor's own text fields name.
const DEFAULT_FONT: &str = "BlenderPro-Medium";
/// The namespace of each status widget of the bottom left panel.
const NS_HEALTH: usize = 0;
const NS_TEMPERATURE: usize = 2;
const NS_DAMAGE: usize = 4;
const NS_HUNGER: usize = 6;
const NS_THIRST: usize = 7;
const NS_DRUG: usize = 9;
/// The body parts, as the injury figure names them and as the wear statistics do.
const PARTS: [(&str, &str); 6] = [
    ("head", "WearHead"),
    ("torso", "WearTorso"),
    ("leftarm", "WearLeftArm"),
    ("rightarm", "WearRightArm"),
    ("leftleg", "WearLeftLeg"),
    ("rightleg", "WearRightLeg"),
];
/// The statuses that are injuries, from the least.
const INJURIES: [&str; 3] = ["Injury", "MajorInjury", "DeadlyInjury"];
/// The states of a status widget, as its bindings number them: the highest is the quiet one.
const MAIN_ALARM: f64 = 0.0;
const MAIN_WARNING: f64 = 1.0;
const MAIN_NORMAL: f64 = 2.0;
/// The health widget's state for no loss of blood, which no capture records: its warning icon stays dark.
const NOT_BLEEDING: f64 = 2.0;
/// A value that was not given.
const UNKNOWN: &str = "x";
/// The two lists of the items panel, by their variables: the namespace each panel reads its own count and class under, and the
/// place in the list of the kind it shows (the grenade panel's namespace is the list's second place).
const WEAPON_IN_HAND: &str = "helditem/isweapon";
const THROWABLES: (&str, &str, usize) = ("throwables", "throwables/[0001]/", 1);
const CONSUMABLES: (&str, &str, usize) = ("consumables", "", 0);
/// In the key: between the kinds of a list, between a class and its count, a list with nothing.
const KIND_SEPARATOR: char = '+';
const COUNT_SEPARATOR: char = '~';
const NOTHING: &str = "0";
/// Body temperatures in the key are tenths of a degree.
const TENTHS: f64 = 10.0;

/// The grenades and consumables on a person, by class name with their number (in the order of the names).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Items {
    pub throwables: Vec<(String, u16)>,
    pub consumables: Vec<(String, u16)>,
}

/// A list of the key: `0` for nothing carried, else `class~count` joined by `+`.
fn list_key(list: &[(String, u16)]) -> String {
    if list.is_empty() {
        return NOTHING.to_string();
    }
    list.iter()
        .map(|(class, n)| format!("{class}{COUNT_SEPARATOR}{n}"))
        .collect::<Vec<_>>()
        .join(&KIND_SEPARATOR.to_string())
}

fn list_of(s: &str) -> Option<Vec<(String, u16)>> {
    if s == NOTHING {
        return Some(vec![]);
    }
    s.split(KIND_SEPARATOR)
        .map(|kind| {
            let (class, n) = kind.split_once(COUNT_SEPARATOR)?;
            is_class(class).then(|| Some((class.to_string(), n.parse().ok()?)))?
        })
        .collect()
}

/// Whether a part of a key can be a class name.
fn is_class(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// What a person's head-up display shows.  `None` is a value nobody recorded.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Readout {
    /// Health, hunger, thirst and drug level in their own units (0 to 100), and the body temperature in degrees Celsius.
    pub health: Option<u16>,
    pub temperature: Option<f64>,
    pub hunger: Option<u16>,
    pub thirst: Option<u16>,
    pub drug: Option<u16>,
    /// The wear of head, torso, left and right arm, left and right leg.
    pub wear: Option<[u16; 6]>,
    /// Whether health, temperature, hunger and thirst were going up (1), down (-1) or neither.
    pub change: [i8; 4],
    /// The items panel, which the game shows while a weapon is in the hand: `None` when it is not shown or not known.
    pub items: Option<Items>,
    /// The class of the item in the hand, a weapon or tool: the game shows its panel while there is one.
    pub held: Option<String>,
    /// Seen through the contact lens, without a helmet.
    pub lens: bool,
}

impl Readout {
    pub fn key(&self) -> String {
        let n = |v: Option<u16>| v.map_or(UNKNOWN.to_string(), |v| v.to_string());
        let temperature = self.temperature.map_or(UNKNOWN.to_string(), |t| {
            format!("{}", (t * TENTHS).round() as i64)
        });
        let wear = self
            .wear
            .map_or(UNKNOWN.to_string(), |w| w.map(|v| v.to_string()).join("-"));
        let change: String = self
            .change
            .iter()
            .map(|&c| match c.signum() {
                1 => 'u',
                -1 => 'd',
                _ => 'n',
            })
            .collect();
        let [throwables, consumables] = self
            .items
            .as_ref()
            .map_or([UNKNOWN; 2].map(String::from), |c| {
                [list_key(&c.throwables), list_key(&c.consumables)]
            });
        let lens = if self.lens {
            format!(".{LENS_PART}")
        } else {
            String::new()
        };
        let held = self.held.as_deref().unwrap_or(UNKNOWN);
        format!("{KEY_PREFIX}{}.{temperature}.{}.{}.{}.{wear}.{change}.{throwables}.{consumables}.{held}{lens}", n(self.health), n(self.hunger), n(self.thirst), n(self.drug))
    }

    pub fn parse(key: &str) -> Option<Readout> {
        let mut parts: Vec<&str> = key.strip_prefix(KEY_PREFIX)?.split('.').collect();
        let lens = parts.last() == Some(&LENS_PART);
        if lens {
            parts.pop();
        }
        let [health, temperature, hunger, thirst, drug, wear, change, throwables, consumables, held] =
            parts[..]
        else {
            return None;
        };
        let items = match (throwables, consumables) {
            (UNKNOWN, UNKNOWN) => None,
            _ => Some(Items {
                throwables: list_of(throwables)?,
                consumables: list_of(consumables)?,
            }),
        };
        fn value<T: std::str::FromStr>(s: &str) -> Option<Option<T>> {
            if s == UNKNOWN {
                Some(None)
            } else {
                s.parse().ok().map(Some)
            }
        }
        let wear = if wear == UNKNOWN {
            None
        } else {
            let each: Vec<u16> = wear
                .split('-')
                .map(|s| s.parse().ok())
                .collect::<Option<_>>()?;
            Some(each.try_into().ok()?)
        };
        let directions: Vec<i8> = change
            .chars()
            .map(|c| match c {
                'u' => Some(1),
                'd' => Some(-1),
                'n' => Some(0),
                _ => None,
            })
            .collect::<Option<_>>()?;
        Some(Readout {
            health: value(health)?,
            temperature: value::<i16>(temperature)?.map(|t| f64::from(t) / TENTHS),
            hunger: value(hunger)?,
            thirst: value(thirst)?,
            drug: value(drug)?,
            wear,
            change: directions.try_into().ok()?,
            items,
            held: match held {
                UNKNOWN => None,
                class => Some(is_class(class).then(|| class.to_string())?),
            },
            lens,
        })
    }
}

/// A condition of the status component: the statistic it watches, its name and the range in which it holds.
#[derive(Clone, Debug, PartialEq)]
struct Condition {
    stat: String,
    status: String,
    min: f64,
    max: f64,
}

/// Walks the component: every `ActorStatusData` under an `ActorStatData`.
fn conditions_in(v: &Value, stat: &str, out: &mut Vec<Condition>) {
    match v {
        Value::Obj(o) => {
            let stat = v.get("statType").and_then(Value::as_str).unwrap_or(stat);
            if let (Some(status), Some(trigger)) = (
                v.get("actorStatusType").and_then(Value::as_str),
                v.get("statusTrigger"),
            ) {
                if let (Some(min), Some(max)) = (
                    trigger.get("triggerMinThreshold").and_then(Value::as_f64),
                    trigger.get("triggerMaxThreshold").and_then(Value::as_f64),
                ) {
                    out.push(Condition {
                        stat: stat.to_string(),
                        status: status.to_string(),
                        min,
                        max,
                    });
                }
            }
            o.fields
                .iter()
                .for_each(|(_, f)| conditions_in(f, stat, out));
        }
        Value::List(l) => l.iter().for_each(|f| conditions_in(f, stat, out)),
        _ => {}
    }
}

fn conditions(d: &Dcb) -> Vec<Condition> {
    let mut out = vec![];
    if let Some(data) = d
        .find_records(STATUS_RECORD, true)
        .first()
        .and_then(|&r| d.record(r).ok())
        .and_then(|r| d.record_data(&r, STATUS_DEPTH).ok())
    {
        conditions_in(&data, "", &mut out);
    }
    out
}

fn holds(all: &[Condition], stat: &str, status: &str, x: f64) -> bool {
    all.iter()
        .any(|c| c.stat == stat && c.status == status && x >= c.min && x <= c.max)
}

fn threshold(all: &[Condition], stat: &str, status: &str) -> Option<(f64, f64)> {
    all.iter()
        .find(|c| c.stat == stat && c.status == status)
        .map(|c| (c.min, c.max))
}

/// The variables the canvases read for a readout.
fn variables(r: &Readout, all: &[Condition]) -> HashMap<String, Var> {
    let mut vars = HashMap::new();
    // the canvas shows the panel only while a weapon is in the hand
    if r.items.is_some() || r.held.is_some() {
        vars.insert(WEAPON_IN_HAND.to_string(), Var::Num(1.0));
    }
    if let Some(held) = &r.items {
        items(&mut vars, THROWABLES, &held.throwables);
        items(&mut vars, CONSUMABLES, &held.consumables);
    }
    let mut set = |name: String, v: f64| vars.insert(name, Var::Num(v));
    set("lensdisplay/isvisible".into(), 1.0);
    for name in ["lensdisplay/isvisoractive", "visor.isactive"] {
        set(name.to_string(), f64::from(u8::from(!r.lens)));
    }
    let alarm = |on: bool| if on { MAIN_ALARM } else { MAIN_NORMAL };
    let mut status = |ns: usize, value: f64, main: f64, change: i8| {
        let at = |name: &str| format!("stateattributes/[{ns:04}]/{name}");
        set(at("active"), 1.0);
        set(at("mainstate"), main);
        for name in ["throttledvalue", "rawvalue", "statevalue1"] {
            set(at(name), value);
        }
        set(at("statevaluechange"), f64::from(change));
    };
    if let Some(h) = r.health {
        status(NS_HEALTH, f64::from(h), alarm(h == 0), r.change[0]);
    }
    if let Some(t) = r.temperature {
        let hurts = holds(all, "BodyTemperature", "Hypothermia", t)
            || holds(all, "BodyTemperature", "Hyperthermia", t);
        status(NS_TEMPERATURE, t, alarm(hurts), r.change[1]);
    }
    for (ns, v, stat, name, change) in [
        (NS_HUNGER, r.hunger, "Hunger", "Starved", r.change[2]),
        (NS_THIRST, r.thirst, "Thirst", "Dehydrated", r.change[3]),
    ] {
        if let Some(v) = v {
            status(
                ns,
                f64::from(v),
                alarm(holds(all, stat, name, f64::from(v))),
                change,
            );
        }
    }
    if let Some(v) = r.drug.filter(|&v| v > 0) {
        let x = f64::from(v);
        let drunk = holds(all, "BloodDrugLevel", "Intoxicated", x)
            || holds(all, "BloodDrugLevel", "MildlyIntoxicated", x);
        let main = if holds(all, "BloodDrugLevel", "Overdosed", x) {
            MAIN_ALARM
        } else if drunk {
            MAIN_WARNING
        } else {
            MAIN_NORMAL
        };
        status(NS_DRUG, x, main, 0);
    }
    if let Some(health) = r.health {
        // the most the health ring can show
        set(
            format!("stateattributes/[{NS_HEALTH:04}]/statevalue4"),
            f64::from(health.max(100)),
        );
        set(
            format!("stateattributes/[{NS_HEALTH:04}]/state2"),
            NOT_BLEEDING,
        );
    }
    if let (Some((_, cold)), Some((hot, _))) = (
        threshold(all, "BodyTemperature", "Hypothermia"),
        threshold(all, "BodyTemperature", "Hyperthermia"),
    ) {
        set("static.minbodytemp".into(), cold);
        set("static.maxbodytemp".into(), hot);
    }
    if let Some(wear) = r.wear {
        set(format!("stateattributes/[{NS_DAMAGE:04}]/active"), 1.0);
        for ((part, stat), worn) in PARTS.iter().zip(wear) {
            let level = INJURIES
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    threshold(all, stat, s).is_some_and(|(min, _)| f64::from(worn) >= min)
                })
                .map(|(i, _)| i + 1)
                .max()
                .unwrap_or(0);
            set(
                format!("stateattributes/[{NS_DAMAGE:04}]/injuryinfo/{part}/severity"),
                level as f64,
            );
        }
    }
    vars
}

/// The variables of one list of the items panel: the number of kinds, each kind of the list, and the one shown in full, which
/// the panel reads under its own namespace.
fn items(
    vars: &mut HashMap<String, Var>,
    (list, shown, place): (&str, &str, usize),
    kinds: &[(String, u16)],
) {
    vars.insert(list.to_string(), Var::Num(kinds.len() as f64));
    let mut put = |ns: String, (class, n): &(String, u16), equipped: bool| {
        vars.insert(format!("{ns}count"), Var::Num(f64::from(*n)));
        vars.insert(format!("{ns}entityclassname"), Var::Str(class.clone()));
        vars.insert(format!("{ns}isequipped"), Var::Bool(equipped));
    };
    let Some(last) = kinds.len().checked_sub(1) else {
        return;
    };
    let pick = place.min(last);
    for (i, kind) in kinds.iter().enumerate() {
        put(format!("{list}/[{i:04}]/"), kind, i == pick);
    }
    if let Some(kind) = kinds.get(pick) {
        put(shown.to_string(), kind, true);
    }
}

/// A font by the name a font record has (`BlenderPro-Medium`) among the fonts of the archive (`Blender Pro Medium`).
fn font_named<'a>(fonts: &'a [Font], name: &str) -> Option<&'a Font> {
    let plain = |s: &str| {
        s.chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase()
    };
    // the full name tells the weights of a family apart
    fonts
        .iter()
        .find(|f| plain(&f.full_name) == plain(name))
        .or_else(|| fonts.iter().find(|f| plain(&f.name) == plain(name)))
}

/// The glyphs the texts of the widgets need, by font name, and each text widget told its font.
pub(crate) fn fonts_of(widgets: &mut [Json], fonts: &[Font]) -> Map<String, Json> {
    let mut used: HashMap<String, std::collections::BTreeSet<char>> = HashMap::new();
    for w in widgets.iter_mut() {
        let Some(label) = w.get("label") else {
            continue;
        };
        let both: String = ["en", "es"]
            .iter()
            .filter_map(|l| label[*l].as_str())
            .collect();
        let chars: Vec<char> = both.chars().chain(both.to_uppercase().chars()).collect();
        let named = w["font"]
            .as_str()
            .filter(|n| !n.is_empty())
            .unwrap_or(DEFAULT_FONT)
            .to_string();
        used.entry(named.clone()).or_default().extend(chars);
        used.entry(named.clone()).or_default().insert(' ');
        w["font"] = json!(named);
    }
    used.into_iter()
        .filter_map(|(name, chars)| {
            let font = font_named(fonts, &name)?;
            let glyphs: Map<String, Json> = font
                .glyphs
                .iter()
                .filter(|g| chars.contains(&g.0))
                .map(|(c, a, p)| (c.to_string(), json!([a, p])))
                .collect();
            Some((
                name,
                json!({"em": EM, "ascent": font.ascent, "descent": font.descent, "glyphs": glyphs}),
            ))
        })
        .collect()
}

/// The localised name of an item: what its attach definition names.
fn item_name(d: &Dcb, class: &str, loc: TextOf) -> Option<[String; 2]> {
    fn key(v: &Value) -> Option<&str> {
        match v {
            Value::Obj(o) => v
                .get("Localization")
                .and_then(|l| l.get("Name"))
                .and_then(Value::as_str)
                .or_else(|| o.fields.iter().find_map(|(_, f)| key(f))),
            Value::List(l) => l.iter().find_map(key),
            _ => None,
        }
    }
    let record = *d
        .find_records(&format!("{ITEM_PREFIX}{class}"), true)
        .first()?;
    let data = d.record_data(&d.record(record).ok()?, ITEM_DEPTH).ok()?;
    loc(key(&data)?).filter(|[en, _]| !en.is_empty())
}

/// A box of the layout: a region, or the place of one widget in it.
fn holder(name: &str, parent: i64, size: [f64; 2], at: [[f64; 2]; 2], flex: Json) -> Json {
    let fixed = |v: f64| json!({"v": v, "m": FIXED});
    json!({"kind": "DisplayWidget", "name": name, "parent": parent, "active": true, "w": fixed(size[0]), "h": fixed(size[1]),
        "pad": [0.0, 0.0, 0.0, 0.0], "anchor": at[0], "pivot": at[1], "pos": [0.0, 0.0], "layer": 0, "alpha": 1.0, "inLayout": true,
        "grow": 0.0, "shrink": 0.0, "flex": flex, "bg": null})
}

/// The size of a flattened widget canvas: the largest of the sizes its own boxes give, and where none gives one the region's.
fn footprint(widgets: &[Json], region: [f64; 2]) -> [f64; 2] {
    let along = |key: &str, or: f64| {
        widgets
            .iter()
            .filter(|w| w["parent"] == -1 && w[key]["m"] == FIXED)
            .filter_map(|w| w[key]["v"].as_f64())
            .fold(None, |most: Option<f64>, v| {
                Some(most.map_or(v, |m| m.max(v)))
            })
            .unwrap_or(or)
    };
    [along("w", region[0]), along("h", region[1])]
}

/// Puts the widgets of a canvas under the box `parent` of `out`.
fn put_under(out: &mut Vec<Json>, parent: usize, mut widgets: Vec<Json>) {
    let base = out.len() as i64;
    for w in widgets.iter_mut() {
        w["parent"] = json!(match w["parent"].as_i64() {
            Some(p) if p >= 0 => base + p,
            _ => parent as i64,
        });
    }
    out.append(&mut widgets);
}

/// Makes the panel of the held item fit without what is not known of it.  Its empty ammunition column and the column of grenades
/// and consumables are together wider than the panel: the empty one gives up the difference (INFERRED: as a CSS flex item would).
/// The fire mode's key hint is left out: neither the mode nor the key is recorded, and it would lie over the grenade's key.
fn fit_held_panel(widgets: &mut [Json]) {
    for w in widgets {
        if w["name"] == WEAPON_CONTENTS {
            w["shrink"] = json!(1.0);
        } else if w["name"] == FIRE_MODE_HINT {
            w["active"] = json!(false);
        }
    }
}

/// The widgets of a layout whose canvas is among `drawn`, each in its region of the screen.
fn lay_out(ctx: &Ctx, layout: &str, drawn: &[&str]) -> Option<Vec<Json>> {
    let d = ctx.d;
    let data = |i: usize, depth: usize| d.record_data(&d.record(i).ok()?, depth).ok();
    let root = data(*d.find_records(layout, true).first()?, 1)?;
    let mut out = vec![];
    for region in root.get("regions")?.as_list()? {
        let region = data(ctx.record(region)?, LAYOUT_DEPTH)?;
        let text = |k: &str| region.get(k).and_then(Value::as_str).unwrap_or("");
        let pair = |k: &str| {
            ["x", "y"].map(|axis| {
                region
                    .get(k)
                    .and_then(|v| v.get(axis))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
            })
        };
        let canvases: Vec<usize> = region
            .get("widgets")
            .and_then(Value::as_list)
            .unwrap_or(&[])
            .iter()
            .filter_map(|w| ctx.record(w.get("canvas")?))
            .filter(|&r| d.record_name(r).is_ok_and(|n| drawn.contains(&n.as_ref())))
            .collect();
        if canvases.is_empty() {
            continue;
        }
        let size = pair("size");
        let region_at = out.len();
        let flex = json!({"dir": text("flexDirection"), "main": text("flexAxisJustification"), "cross": text("flexCrossAxisJustification"),
            "item": text("flexItemAlignment"), "col": 0.0, "row": 0.0, "wrap": ""});
        out.push(holder(
            text("name"),
            -1,
            size,
            [pair("anchor"), pair("pivot")],
            flex,
        ));
        for canvas in canvases {
            let widgets = flatten(ctx, canvas);
            let place = out.len();
            out.push(holder(
                "",
                region_at as i64,
                footprint(&widgets, size),
                [[0.0; 2]; 2],
                Json::Null,
            ));
            put_under(&mut out, place, widgets);
        }
    }
    Some(out)
}

/// The picture of the display `key` as the JSON of `bbcanvas::canvas_json`, with the glyphs of `fonts` its texts need; `None` for a
/// key that is none or records without it.
pub fn hud_json(d: &Dcb, key: &str, loc: TextOf, fonts: &[Font]) -> Option<Json> {
    let (look, drawn, vars): (&Look, &[&str], HashMap<String, Var>) =
        match key.strip_prefix(KEY_PREFIX)?.strip_prefix(COMPASS_PART) {
            Some(degrees) => {
                let degrees: u16 = degrees.parse().ok().filter(|&y| y < FULL_TURN)?;
                let yaw = (COMPASS_YAW.to_string(), Var::Num(f64::from(degrees)));
                (&VISOR, &[COMPASS_WIDGET], HashMap::from([yaw]))
            }
            None => {
                let readout = Readout::parse(key)?;
                let mut vars = variables(&readout, &conditions(d));
                if let Some(name) = readout
                    .held
                    .as_deref()
                    .and_then(|class| item_name(d, class, loc))
                {
                    let [en, es] = name;
                    vars.insert(HELD_NAME.to_string(), Var::Lit(both(&en, &es)));
                }
                let look = if readout.lens { &LENS } else { &VISOR };
                (look, &PERSON_WIDGETS, vars)
            }
        };
    let ctx = Ctx {
        d,
        loc,
        brand: look.brands.to_string(),
        palette: palette(d, &format!("{STYLE_PREFIX}{}", look.brand)),
        vars,
        deep_styles: true,
        looks: false,
        aspect: 1.0,
        // the heading tape places its marks by `PosY`
        library_rows: true,
        inventory: false,
    };
    let mut widgets = lay_out(&ctx, look.layout, drawn)?;
    fit_held_panel(&mut widgets);
    let glyphs = fonts_of(&mut widgets, fonts);
    let mut doc = doc_json(
        &ctx,
        key,
        look.layout,
        look.brand,
        CANVAS_SIZE,
        widgets,
        BACKDROP,
    );
    doc["fonts"] = json!(glyphs);
    Some(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_round_trips_and_keeps_what_was_not_given() {
        let r = Readout {
            health: Some(73),
            temperature: Some(36.5),
            hunger: None,
            thirst: Some(5),
            drug: Some(0),
            wear: Some([0, 14, 250, 0, 0, 0]),
            change: [-1, 0, 0, 1],
            items: None,
            held: None,
            lens: false,
        };
        assert_eq!(r.key(), "hud.73.365.x.5.0.0-14-250-0-0-0.dnnu.x.x.x");
        assert_eq!(Readout::parse(&r.key()), Some(r));
        assert_eq!(
            Readout::parse(&Readout::default().key()),
            Some(Readout::default())
        );
        let held = Items {
            throwables: vec![("test_frag".into(), 4)],
            consumables: vec![],
        };
        let items = Readout {
            items: Some(held),
            held: Some("test_rifle-01".into()),
            ..Readout::default()
        };
        assert_eq!(
            items.key(),
            "hud.x.x.x.x.x.x.nnnn.test_frag~4.0.test_rifle-01"
        );
        assert_eq!(Readout::parse(&items.key()).as_ref(), Some(&items));
        let bare = Readout {
            lens: true,
            ..items
        };
        assert_eq!(
            bare.key(),
            "hud.x.x.x.x.x.x.nnnn.test_frag~4.0.test_rifle-01.lens"
        );
        assert_eq!(Readout::parse(&bare.key()), Some(bare));
        for bad in [
            "hud.lens",
            "hud.x.x.x.x.x.x.nnnn.x.x.x.visor",
            "hud.",
            "mfd.DRAK.Shields.100",
            "hud.1.2.3.4.5.6.nnnn",
            "hud.x.x.x.x.x.x.nnnn.x.x",
            "hud.a.x.x.x.x.x.nnnn.x.x.x",
            "hud.x.x.x.x.x.x.nnn.x.x.x",
            "hud.x.x.x.x.x.x.nnnn.x.0.x",
            "hud.x.x.x.x.x.x.nnnn.a.0.x",
            "hud.x.x.x.x.x.x.nnnn.a/~1.0.x",
            "hud.x.x.x.x.x.x.nnnn.x.x.a/b",
        ] {
            assert_eq!(Readout::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_widget_takes_the_largest_size_its_boxes_give_and_hangs_under_its_place() {
        let widgets = vec![
            json!({"parent": -1, "w": {"v": 400.0, "m": "Fixed"}, "h": {"v": 1.0, "m": "Auto"}}),
            json!({"parent": -1, "w": {"v": 500.0, "m": "Fixed"}, "h": {"v": 1.0, "m": "Percent"}}),
            json!({"parent": 1, "w": {"v": 900.0, "m": "Fixed"}, "h": {"v": 900.0, "m": "Fixed"}}),
        ];
        assert_eq!(footprint(&widgets, [700.0, 300.0]), [500.0, 300.0]);
        let mut out = vec![json!({"parent": -1})];
        put_under(&mut out, 0, widgets);
        let parents: Vec<i64> = out.iter().filter_map(|w| w["parent"].as_i64()).collect();
        assert_eq!(parents, [-1, 0, 0, 2]);
    }

    #[test]
    fn a_list_of_items_counts_its_kinds_and_shows_the_one_the_panel_reads() {
        let mut v = HashMap::new();
        items(
            &mut v,
            THROWABLES,
            &[("test_flash".into(), 1), ("test_frag".into(), 3)],
        );
        assert_eq!(v.get("throwables"), Some(&Var::Num(2.0)));
        assert_eq!(v.get("throwables/[0001]/count"), Some(&Var::Num(3.0)));
        assert_eq!(
            v.get("throwables/[0000]/isequipped"),
            Some(&Var::Bool(false))
        );
        let mut one = HashMap::new();
        items(&mut one, CONSUMABLES, &[("test_pen".into(), 2)]);
        assert_eq!(
            (one.get("count"), one.get("entityclassname")),
            (Some(&Var::Num(2.0)), Some(&Var::Str("test_pen".into())))
        );
    }

    #[test]
    fn variables_leave_out_what_was_not_given_and_raise_the_alarm_in_a_threshold_range() {
        let all = [
            Condition {
                stat: "Thirst".into(),
                status: "Dehydrated".into(),
                min: 0.0,
                max: 15.0,
            },
            Condition {
                stat: "WearTorso".into(),
                status: "Injury".into(),
                min: 250.0,
                max: 500.0,
            },
            Condition {
                stat: "WearTorso".into(),
                status: "MajorInjury".into(),
                min: 500.0,
                max: 700.0,
            },
        ];
        let v = variables(
            &Readout {
                thirst: Some(9),
                wear: Some([0, 600, 0, 0, 0, 0]),
                ..Readout::default()
            },
            &all,
        );
        assert_eq!(
            v.get("stateattributes/[0007]/mainstate"),
            Some(&Var::Num(MAIN_ALARM))
        );
        assert_eq!(
            v.get("stateattributes/[0004]/injuryinfo/torso/severity"),
            Some(&Var::Num(2.0))
        );
        assert!(
            !v.contains_key("stateattributes/[0000]/active")
                && !v.contains_key("stateattributes/[0006]/active")
        );
    }
}

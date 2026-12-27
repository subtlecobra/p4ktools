//! The picture of a person's head-up display as data: the game's own visor canvas (`H_HUD_Visor_A`: the visor's frame and the
//! player status panel) in the visor's style, or without a helmet its contact lens canvas (`H_HUD_Lens_A`), with the values of a person given and everything else left out.
//!
//! CONFIRMED on the records: the canvas, its nested canvases, the variables their bindings read (`stateattributes/[n]/...`, one
//! namespace per status widget), the statistic list `ActorStatType` and the thresholds of `ActorStatusComponent.PlayerStatusPU`.
//! INFERRED: which namespace index is which widget (by the widget canvases' order), that a status is shown in the game's alarm
//! colour while its value is inside the threshold range of a condition of the component, the injury levels from the wear
//! thresholds, and the range of the body temperature scale (the temperatures at which cold and heat start to hurt).
//!
//! A display is named by a key `hud.<health>.<temp>.<hunger>.<thirst>.<drug>.<wear>.<change>.<throwables>.<consumables>` (see
//! [`Readout`], with `.lens` after it for a bare head), so that it can be asked for and kept like any other screen.  A value that is `x` was not given: its widget is not
//! drawn.
//!
//! The grenades and consumables panel is the game's own (`HC_HUD_WeaponsAndHeldItems_A`), which its bindings show only with the
//! visor on and a weapon in the hand.  INFERRED: its variables are filled by
//! game code, so which kind it shows as the one in hand is not known (one of them is shown) and no key binding is
//! written; the list variables are the ones the canvases name (`/throwables`, `/consumables`).

use crate::bbcanvas::TextOf;
use crate::bbflat::{doc_json, flatten, palette, Ctx, Var};
use p4k_formats::dcb::{Dcb, Value};
use p4k_formats::swffont::{Font, EM};
use serde_json::{json, Map, Value as Json};
use std::collections::HashMap;

/// The start of the key of a head-up display.
pub const KEY_PREFIX: &str = "hud.";
/// The display of a helmet's visor, and the one the contact lens shows a bare head.
const VISOR: Look = Look {
    canvas: "BuildingBlocks_Canvas.H_HUD_Visor_A",
    brand: "SC_VISOR",
    brands: "SC_VISOR,S_VISR_A",
};
const LENS: Look = Look {
    canvas: "BuildingBlocks_Canvas.H_HUD_Lens_A",
    brand: "SC_LENS",
    brands: "SC_LENS",
};
const STYLE_PREFIX: &str = "BuildingBlocks_Style.";
/// The last part of the key of a lens display.
const LENS_PART: &str = "lens";
/// The number under each status widget of the lens, and the size that fits its box (the widgets are 85 units high, of which the
/// body takes four fifths and the number three tenths of that).  The records give no size: at the heading style's the number
/// ran into the icon above it.
const LENS_VALUE: &str = "Value";
const LENS_VALUE_PX: f64 = 20.0;
/// How far below its place the number is written: the thermometer and the ring still reach it there.  INFERRED: the game's
/// letters are not as tall as the page's.
const LENS_VALUE_DROP: f64 = 4.0;

/// The canvas of a display, the style its palette is in and the brand styles, later ones over earlier ones.
struct Look {
    canvas: &'static str,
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
            (!class.is_empty()
                && class
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .then(|| Some((class.to_string(), n.parse().ok()?)))?
        })
        .collect()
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
        format!("{KEY_PREFIX}{}.{temperature}.{}.{}.{}.{wear}.{change}.{throwables}.{consumables}{lens}", n(self.health), n(self.hunger), n(self.thirst), n(self.drug))
    }

    pub fn parse(key: &str) -> Option<Readout> {
        let mut parts: Vec<&str> = key.strip_prefix(KEY_PREFIX)?.split('.').collect();
        let lens = parts.last() == Some(&LENS_PART);
        if lens {
            parts.pop();
        }
        let [health, temperature, hunger, thirst, drug, wear, change, throwables, consumables] =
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
    if let Some(held) = &r.items {
        // the canvas shows the panel only while a weapon is in the hand
        vars.insert(WEAPON_IN_HAND.to_string(), Var::Num(1.0));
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

/// Writes the lens's numbers at the size of their boxes, a little below them.
fn fit_values(widgets: &mut [Json]) {
    for w in widgets.iter_mut().filter(|w| w["name"] == LENS_VALUE) {
        w["size"] = json!(LENS_VALUE_PX);
        w["pos"] = json!([0.0, LENS_VALUE_DROP]);
    }
}

/// The picture of the display `key` as the JSON of `bbcanvas::canvas_json`, with the glyphs of `fonts` its texts need; `None` for a
/// key that is none or records without it.
pub fn hud_json(d: &Dcb, key: &str, loc: TextOf, fonts: &[Font]) -> Option<Json> {
    let readout = Readout::parse(key)?;
    let look = if readout.lens { &LENS } else { &VISOR };
    let root = d.find_records(look.canvas, true).first().copied()?;
    let pal = palette(d, &format!("{STYLE_PREFIX}{}", look.brand));
    let ctx = Ctx {
        d,
        loc,
        brand: look.brands.to_string(),
        palette: pal,
        vars: variables(&readout, &conditions(d)),
        deep_styles: true,
        looks: false,
        aspect: 1.0,
        library_rows: false,
        inventory: false,
    };
    let mut widgets = flatten(&ctx, root);
    if readout.lens {
        fit_values(&mut widgets);
    }
    let glyphs = fonts_of(&mut widgets, fonts);
    let mut doc = doc_json(
        &ctx,
        key,
        look.canvas,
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
            lens: false,
        };
        assert_eq!(r.key(), "hud.73.365.x.5.0.0-14-250-0-0-0.dnnu.x.x");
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
            ..Readout::default()
        };
        assert_eq!(items.key(), "hud.x.x.x.x.x.x.nnnn.test_frag~4.0");
        assert_eq!(Readout::parse(&items.key()).as_ref(), Some(&items));
        let bare = Readout {
            lens: true,
            ..items
        };
        assert_eq!(bare.key(), "hud.x.x.x.x.x.x.nnnn.test_frag~4.0.lens");
        assert_eq!(Readout::parse(&bare.key()), Some(bare));
        for bad in [
            "hud.lens",
            "hud.x.x.x.x.x.x.nnnn.x.x.visor",
            "hud.",
            "mfd.DRAK.Shields.100",
            "hud.1.2.3.4.5.6.nnnn",
            "hud.a.x.x.x.x.x.nnnn.x.x",
            "hud.x.x.x.x.x.x.nnn.x.x",
            "hud.x.x.x.x.x.x.nnnn.x.0",
            "hud.x.x.x.x.x.x.nnnn.a.0",
            "hud.x.x.x.x.x.x.nnnn.a/~1.0",
        ] {
            assert_eq!(Readout::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_numbers_of_the_lens_are_written_at_the_size_of_their_boxes() {
        let mut widgets = vec![
            json!({"name": "Value", "size": 32.0}),
            json!({"name": "Icon", "size": 32.0}),
        ];
        fit_values(&mut widgets);
        assert_eq!(
            [&widgets[0]["size"], &widgets[1]["size"]],
            [&json!(LENS_VALUE_PX), &json!(32.0)]
        );
        assert_eq!(
            [&widgets[0]["pos"], &widgets[1]["pos"]],
            [&json!([0.0, LENS_VALUE_DROP]), &Json::Null]
        );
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

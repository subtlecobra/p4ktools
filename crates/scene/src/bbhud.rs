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
//! INFERRED from screenshots of the game (its code raises the flag each status box is drawn by): a box shows only while its
//! statistic is away from rest, that is health below full, a body temperature that hurts, starved, dehydrated, any drug in the
//! blood, or an injury.
//!
//! MEASURED on screenshots, not read from the records: the three thin lines under the heading tape.  Both screenshots show
//! them, and no canvas of the layout names their art.  Also measured there, where the records as flattened here differ: the
//! place and size of the heading tape's numbers and marks, that the tape has none of the small brackets its canvas names, and
//! that the status boxes fill their row from the left.
//!
//! A display is named by a key `hud.<health>.<temp>.<hunger>.<thirst>.<drug>.<wear>.<change>.<throwables>.<consumables>.<held>` (see
//! [`Readout`], with `.<ammo>` after it for a weapon with magazines, and `.lens` after it for a bare head), so that it can be asked for and kept like any other screen.  A value that is `x` was not given: its widget is not
//! drawn.
//!
//! The panel of held things is the game's own (`HC_HUD_WeaponMain`), which its bindings show only with a weapon in the hand.
//! INFERRED: its variables are filled by game code; the list variables are the ones the canvases name (`/throwables`,
//! `/consumables`), the name over it is the localised name of the held item and the keys written are the game's default ones.
//! Which kind of grenade or consumable is in hand is not recorded: the first is shown, with a `?` where more than one is carried.
//!
//! The ammunition column is the game's weapon layout.  A capture says how many rounds a magazine had when it was spawned, not how
//! many it has: the count gets a `?` once the weapon has been fired since, and what nobody recorded shows dashes.  The fire mode
//! drawn is the first of the weapon's, moved on by each recorded switch, so it is marked `?` as a guess.  The boxes of the
//! holograms only name the class of what goes in them (`entity`, and `entityBox` for a part of the box): the page draws them.

use crate::bbcanvas::TextOf;
use crate::bbflat::{both, doc_json, flatten, palette, Ctx, Var, SLOT_PREFIX};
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
/// The three lines under the heading tape, on the canvas of [`CANVAS_SIZE`]: their heights, thickness and colour, the half
/// width of the straight middle part, and from where to where the side parts run, how far they drop by their ends, in how
/// many pieces they are drawn and how much of their strength they lose.
const LINE_Y: [f64; 3] = [39.5, 43.0, 46.5];
const LINE_THICKNESS: f64 = 1.5;
const LINE_COLOUR: [f64; 3] = [70.0, 150.0, 215.0];
const LINE_STRENGTH: f64 = 0.7;
const LINE_MIDDLE: f64 = 68.0;
const LINE_SIDE: [f64; 2] = [72.0, 305.0];
const LINE_DROP: f64 = 5.5;
const LINE_PIECES: u32 = 8;
const LINE_FADE: f64 = 0.85;
/// The heading tape as the screenshots have it: its brackets (not shown), the box of its marks and numbers (turned a quarter,
/// so a number's `x` is its height) moved down, the marks' length and strength, the numbers' height and size.
const TAPE_BRACKETS: &str = "HeadingTapeGreeble";
const TAPE_BOX: &str = "TapeContainer";
const TAPE_DOWN: f64 = 3.5;
const TAPE_MARK: &str = "Tick";
const TAPE_MARK_LENGTH: f64 = 12.0;
const TAPE_MARK_STRENGTH: f64 = 0.7;
const TAPE_NUMBER_AT: f64 = 16.0;
const TAPE_NUMBER_SIZE: f64 = 17.0;
/// The row of status boxes: its items are in reverse order, and `End` of a reversed row is its left.
const STATUS_ROW: &str = "StatusWidgetContainer";
const ROW_END: &str = "End";
/// The variable the name of the held item is given under (see `bbflat`).
const HELD_NAME: &str = "helditem/name";
const ITEM_PREFIX: &str = "EntityClassDefinition.";
const ITEM_DEPTH: usize = 8;
const LAYOUT_DEPTH: usize = 6;
/// The column of the held item's panel that game code fills with its ammunition, and the panel's hint for the key of the fire mode.
const WEAPON_CONTENTS: &str = "Weapon Contents";
const FIRE_MODE_HINT: &str = "Keybinding Base";
/// The canvas of the game's weapon column: the ammunition count, the magazine bar, the fire mode and the reserve.
const WEAPON_LAYOUT: &str = "BuildingBlocks_Canvas.HC_HUD_Weapon_Layout_Standard";
/// The variables that canvas reads.
const AMMO_COUNT: &str = "helditem/ammo/ammocount";
const AMMO_CAPACITY: &str = "helditem/ammo/maxammocount";
const AMMO_RESERVE: &str = "helditem/ammo/inventoryammocount";
const MODE_COUNT: &str = "firemodecount";
const MODE_INDEX: &str = "firemodeindex";
const MODE_TAG: &str = "firemodetagguid";
const FIRE_ACTIONS: &str = "fireActions";
const MODE_TAG_FIELD: &str = "uiBindingsTag";
/// The most modes the panel has pips for.
const MAX_MODES: usize = 3;
/// The text widgets of the count and the reserve (with their leading zeros), and what stands for a value nobody recorded.
const COUNT_TEXTS: [&str; 2] = ["currentAmmoCount", "greeble_ammoCount"];
const RESERVE_TEXTS: [&str; 2] = ["maxAmmoCount", "greeble_maxAmmoCount"];
const UNKNOWN_COUNT: &str = "---";
/// What follows a count that shots may have lowered since it was told.
const DOUBTFUL: char = '?';
/// The key hints of the grenade's and the consumable's columns, the game's default keys.
const KEY_HINT: &str = "Keybind";
const KEYS: [&str; 2] = ["G", "4"];
/// The box the game draws the held item into as a hologram.
const HELD_ENTITY: &str = "HeldEntity";
/// MEASURED on a screenshot of the game, for what the flattened records leave unlit or uncoloured in the weapon column: the
/// panel's backdrop and the dim zeros behind the reserve, the teal of the count and its magazine bar, the white of the name and
/// the fire mode's picture, the red of an empty reserve and the number of its digits.  Also measured: the held item's name stands
/// over the ammunition.
const BACKDROP_ART: &str = "weapon_widget_backdrop";
const BACKDROP_STRENGTH: f64 = 0.12;
const ZEROS_STRENGTH: f64 = 0.2;
const TEAL: [f64; 3] = [117.0, 255.0, 199.0];
const WHITE: [f64; 3] = [232.0, 242.0, 255.0];
const RED: [f64; 3] = [255.0, 92.0, 72.0];
const RESERVE_DIGITS: usize = 4;
const HELD_PREVIEW: &str = "WeaponEquippedPreview";
const HELD_FIRST: i64 = -1;
const HELD_NAME_TEXT: &str = "HeldItemName";
const MODE_ICON: &str = "FireModeIcon";
const MAGAZINE_BAR: [&str; 2] = ["AmmoBarBG", "AmmoBarCurrent"];
/// The hints of the game for spare magazines in the backpack and a reload from it, states no capture tells.
const BACKPACK_HINTS: [&str; 3] = ["Backpack", "MoreMags", "ReloadFromBackpack"];
/// The visor's brand styles name art of the single-player game that the archive does not hold; the same pieces stand in the
/// persistent game's folder. INFERRED from the names.
const MISSING_ART: [&str; 2] = [
    "SQ42/Default/S42_Pilot_Visor_",
    "SQ42/Default/S42_Visor_",
];
const HELD_ART: &str = "SC/Default/PU_Generic_Visor_";
/// The stripes of the magazine bar (the game plays its art to the share that is left, which is not read here): their height,
/// the gap between them and the angle they lie at.
const BAR_STRIPES: [f64; 3] = [3.0, 2.0, 180.0];
const MODE_PIP: &str = "Mode ";
/// How lit the pip of the mode that is on is, and the others.
const PIP_STRENGTH: [f64; 2] = [0.9, 0.25];
/// The box of the fire mode's picture, and the mark that says the mode is a guess: its size, font and place beside it.
const MODE_BOX: &str = "FireMode_base";
const GUESS_MARK: &str = "?";
const GUESS_SIZE: f64 = 22.0;
const HEALTH_PICTURE: &str = "HealthIconSmall";
const BASE: [f64; 3] = [141.0, 204.0, 255.0];
/// The columns of the grenade and of the consumable, and the part of each (left, top, width, height as shares) its hologram
/// is drawn in. MEASURED.
const ITEM_COLUMNS: [&str; 2] = ["Throwable", "Consumable"];
const ITEM_BOX: [f64; 4] = [0.1, 0.3, 0.6, 0.48];
/// A size that stands for itself, not for a share of what is around.
const FIXED: &str = "Fixed";
const PERCENT: &str = "Percent";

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
/// The picture inside the health ring: the game's code picks one of its alarms by number; a number of none of them leaves the
/// ring its cross.
const HEALTH_ICON: &str = "healthwidgeticon";
const NO_ALARM_ICON: f64 = -1.0;
/// A value that was not given.
const UNKNOWN: &str = "x";
/// In the key: between the values of the ammunition.
const AMMO_SEPARATOR: char = '-';
/// The two lists of the items panel, by their variables: the namespace each panel reads its own count and class under, and the
/// place in the list of the kind it shows (the grenade panel's namespace is the list's second place).
const WEAPON_IN_HAND: &str = "helditem/isweapon";
const THROWABLES: (&str, &str, usize) = ("throwables", "throwables/[0001]/", 1);
const CONSUMABLES: (&str, &str, usize) = ("consumables", "", 0);
/// In the key: between the kinds of a list, between a class and its count, a list with nothing.
const KIND_SEPARATOR: char = '+';
const COUNT_SEPARATOR: char = '~';
const NOTHING: &str = "0";
/// The parts of a key that has ammunition.
const AMMO_PARTS: usize = 11;
/// Health in its own units when nothing is wrong with it.
const FULL_HEALTH: u16 = 100;
/// Body temperatures and drug levels in the key are in tenths.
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

/// The ammunition of the held weapon.  `None` is a value nobody recorded.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ammo {
    /// The rounds in the loaded magazine as they were last told, and how many it holds.
    pub rounds: Option<u32>,
    pub capacity: Option<u32>,
    /// The rounds in the spare magazines on the person.
    pub reserve: Option<u32>,
    /// How often the fire mode was changed: the mode shown is the first, moved on by this.
    pub switches: u32,
    /// Whether the weapon fired since `rounds` were told.
    pub fired: bool,
}

/// A part of the key: `rounds-capacity-reserve-switches-fired`.
fn ammo_key(a: &Ammo) -> String {
    let n = |v: Option<u32>| v.map_or(UNKNOWN.to_string(), |v| v.to_string());
    format!(
        "{}{AMMO_SEPARATOR}{}{AMMO_SEPARATOR}{}{AMMO_SEPARATOR}{}{AMMO_SEPARATOR}{}",
        n(a.rounds),
        n(a.capacity),
        n(a.reserve),
        a.switches,
        u8::from(a.fired)
    )
}

fn ammo_of(s: &str) -> Option<Ammo> {
    let n = |s: &str| {
        if s == UNKNOWN {
            Some(None)
        } else {
            s.parse().ok().map(Some)
        }
    };
    let parts: Vec<&str> = s.split(AMMO_SEPARATOR).collect();
    let [rounds, capacity, reserve, switches, fired] = parts[..] else {
        return None;
    };
    Some(Ammo {
        rounds: n(rounds)?,
        capacity: n(capacity)?,
        reserve: n(reserve)?,
        switches: switches.parse().ok()?,
        fired: match fired {
            "0" => false,
            "1" => true,
            _ => return None,
        },
    })
}

/// What a person's head-up display shows.  `None` is a value nobody recorded.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Readout {
    /// Health, hunger and thirst in their own units (0 to 100), the drug level in per cent and the body temperature in degrees
    /// Celsius.
    pub health: Option<u16>,
    pub temperature: Option<f64>,
    pub hunger: Option<u16>,
    pub thirst: Option<u16>,
    pub drug: Option<f64>,
    /// The wear of head, torso, left and right arm, left and right leg.
    pub wear: Option<[u16; 6]>,
    /// Whether health, temperature, hunger and thirst were going up (1), down (-1) or neither.
    pub change: [i8; 4],
    /// The items panel, which the game shows while a weapon is in the hand: `None` when it is not shown or not known.
    pub items: Option<Items>,
    /// The class of the item in the hand, a weapon or tool: the game shows its panel while there is one.
    pub held: Option<String>,
    /// The ammunition of the held weapon, `None` for a thing that takes none.
    pub ammo: Option<Ammo>,
    /// Seen through the contact lens, without a helmet.
    pub lens: bool,
}

impl Readout {
    pub fn key(&self) -> String {
        let n = |v: Option<u16>| v.map_or(UNKNOWN.to_string(), |v| v.to_string());
        let tenths = |v: Option<f64>| {
            v.map_or(UNKNOWN.to_string(), |v| {
                format!("{}", (v * TENTHS).round() as i64)
            })
        };
        let temperature = tenths(self.temperature);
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
        let ammo = self
            .ammo
            .as_ref()
            .map_or(String::new(), |a| format!(".{}", ammo_key(a)));
        format!("{KEY_PREFIX}{}.{temperature}.{}.{}.{}.{wear}.{change}.{throwables}.{consumables}.{held}{ammo}{lens}", n(self.health), n(self.hunger), n(self.thirst), tenths(self.drug))
    }

    pub fn parse(key: &str) -> Option<Readout> {
        let mut parts: Vec<&str> = key.strip_prefix(KEY_PREFIX)?.split('.').collect();
        let lens = parts.last() == Some(&LENS_PART);
        if lens {
            parts.pop();
        }
        let ammo = match parts.len() {
            AMMO_PARTS => Some(ammo_of(parts.pop()?)?),
            _ => None,
        };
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
        let tenths = |s| value::<i16>(s).map(|v| v.map(|v| f64::from(v) / TENTHS));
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
            temperature: tenths(temperature)?,
            hunger: value(hunger)?,
            thirst: value(thirst)?,
            drug: tenths(drug)?,
            wear,
            change: directions.try_into().ok()?,
            items,
            ammo,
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
    if let Some(h) = r.health.filter(|&h| h < FULL_HEALTH) {
        status(NS_HEALTH, f64::from(h), alarm(h == 0), r.change[0]);
    }
    let hurts = |t: f64| {
        holds(all, "BodyTemperature", "Hypothermia", t)
            || holds(all, "BodyTemperature", "Hyperthermia", t)
    };
    if let Some(t) = r.temperature.filter(|&t| hurts(t)) {
        status(NS_TEMPERATURE, t, MAIN_ALARM, r.change[1]);
    }
    for (ns, v, stat, name, change) in [
        (NS_HUNGER, r.hunger, "Hunger", "Starved", r.change[2]),
        (NS_THIRST, r.thirst, "Thirst", "Dehydrated", r.change[3]),
    ] {
        if let Some(v) = v.map(f64::from).filter(|&v| holds(all, stat, name, v)) {
            status(ns, v, MAIN_ALARM, change);
        }
    }
    if let Some(x) = r.drug.filter(|&x| x > 0.0) {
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
        set(HEALTH_ICON.into(), NO_ALARM_ICON);
    }
    if let (Some((_, cold)), Some((hot, _))) = (
        threshold(all, "BodyTemperature", "Hypothermia"),
        threshold(all, "BodyTemperature", "Hyperthermia"),
    ) {
        set("static.minbodytemp".into(), cold);
        set("static.maxbodytemp".into(), hot);
    }
    if let Some(wear) = r.wear {
        let levels = PARTS.iter().zip(wear).map(|((part, stat), worn)| {
            let level = INJURIES
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    threshold(all, stat, s).is_some_and(|(min, _)| f64::from(worn) >= min)
                })
                .map(|(i, _)| i + 1)
                .max()
                .unwrap_or(0);
            (part, level)
        });
        let levels: Vec<(&&str, usize)> = levels.collect();
        if levels.iter().any(|&(_, level)| level > 0) {
            set(format!("stateattributes/[{NS_DAMAGE:04}]/active"), 1.0);
        }
        for (part, level) in levels {
            set(
                format!("stateattributes/[{NS_DAMAGE:04}]/injuryinfo/{part}/severity"),
                level as f64,
            );
        }
    }
    if let Some(ammo) = &r.ammo {
        vars.insert(
            format!("{SLOT_PREFIX}{}", WEAPON_CONTENTS.to_lowercase()),
            Var::Str(WEAPON_LAYOUT.to_string()),
        );
        for (name, v) in [
            (AMMO_COUNT, ammo.rounds),
            (AMMO_CAPACITY, ammo.capacity),
            (AMMO_RESERVE, ammo.reserve),
        ] {
            if let Some(v) = v {
                vars.insert(name.to_string(), Var::Num(f64::from(v)));
            }
        }
    }
    vars
}

/// The interface tags of the modes of a weapon, in the order it goes through them.
fn fire_modes(d: &Dcb, class: &str) -> Vec<String> {
    fn actions(v: &Value) -> Option<&[Value]> {
        match v {
            Value::Obj(o) => v
                .get(FIRE_ACTIONS)
                .and_then(Value::as_list)
                .filter(|l| !l.is_empty())
                .or_else(|| o.fields.iter().find_map(|(_, f)| actions(f))),
            Value::List(l) => l.iter().find_map(actions),
            _ => None,
        }
    }
    fn tag(v: &Value) -> Option<String> {
        match v {
            Value::Obj(o) => match v.get(MODE_TAG_FIELD) {
                Some(Value::Ref(i, guid)) if *i != u32::MAX => Some(guid.clone()),
                _ => o.fields.iter().find_map(|(_, f)| tag(f)),
            },
            Value::List(l) => l.iter().find_map(tag),
            _ => None,
        }
    }
    let data = d
        .find_records(&format!("{ITEM_PREFIX}{class}"), true)
        .first()
        .and_then(|&r| d.record(r).ok())
        .and_then(|r| d.record_data(&r, ITEM_DEPTH).ok());
    data.as_ref().and_then(actions).map_or_else(Vec::new, |all| {
        all.iter().map(|a| tag(a).unwrap_or_default()).collect()
    })
}

/// The variables of the fire mode: which of `tags` is on after `switches` changes.
fn mode_variables(vars: &mut HashMap<String, Var>, tags: &[String], switches: u32) {
    let Some(count) = u32::try_from(tags.len()).ok().filter(|&n| n > 0) else {
        return;
    };
    let index = (switches % count) as usize;
    let shown = tags.len().min(MAX_MODES);
    vars.insert(MODE_COUNT.to_string(), Var::Num(shown as f64));
    vars.insert(
        MODE_INDEX.to_string(),
        Var::Num(index.min(shown - 1) as f64),
    );
    vars.insert(MODE_TAG.to_string(), Var::Str(tags[index].clone()));
}

/// Colours and places the weapon column as the screenshot has it (see the measured constants), with `ammo` the ammunition,
/// `mode` the place of the fire mode that is on and `items` the grenades and consumables carried; `fonts` size the zeros behind the reserve.
fn fit_weapon_column(
    widgets: &mut Vec<Json>,
    ammo: Option<&Ammo>,
    mode: Option<usize>,
    items: Option<&Items>,
    fonts: &[Font],
) {
    let colour = |[r, g, b]: [f64; 3]| json!([r, g, b, 1.0]);
    let share = ammo.and_then(|a| {
        let capacity = a.capacity.filter(|&c| c > 0)?;
        Some(f64::from(a.rounds?) / f64::from(capacity))
    });
    let reserve = ammo.and_then(|a| a.reserve);
    // the number of the reserve, for the zeros that stand before it
    let number = widgets
        .iter()
        .find(|w| w["name"] == RESERVE_TEXTS[0])
        .cloned();
    let mut mode_box = None;
    for (at, w) in widgets.iter_mut().enumerate() {
        let name = w["name"].as_str().unwrap_or("").to_string();
        let name = name.as_str();
        if let Some(path) = w["image"].as_str() {
            let held = MISSING_ART
                .iter()
                .fold(path.to_string(), |p, m| p.replace(m, HELD_ART));
            if held.contains(HEALTH_PICTURE) {
                w["color"] = colour(BASE);
            }
            if held.contains(BACKDROP_ART) {
                w["alpha"] = json!(BACKDROP_STRENGTH);
            }
            w["image"] = json!(held);
        }
        if BACKPACK_HINTS.contains(&name) {
            w["active"] = json!(false);
        } else if name == HELD_PREVIEW {
            w["order"] = json!(HELD_FIRST);
        } else if name == HELD_NAME_TEXT || name == MODE_ICON {
            w["color"] = colour(WHITE);
        } else if name == MODE_BOX {
            mode_box = Some(at);
        } else if let Some(pip) = name
            .strip_prefix(MODE_PIP)
            .and_then(|n| n.parse::<usize>().ok())
        {
            let on = mode.is_some_and(|m| m + 1 == pip);
            let strength = PIP_STRENGTH[usize::from(!on)];
            let [r, g, b] = WHITE;
            w["bg"] = json!([r, g, b, strength]);
        } else if name == COUNT_TEXTS[0] || name == MAGAZINE_BAR[0] {
            w["color"] = colour(TEAL);
        } else if name == MAGAZINE_BAR[1] {
            let [r, g, b] = TEAL;
            let [size, space, angle] = BAR_STRIPES;
            w.as_object_mut().map(|o| o.remove("image"));
            w["bg"] = json!([r, g, b, 1.0]);
            w["segments"] = json!({"size": size, "space": space, "angle": angle});
            match share {
                Some(share) => w["h"] = json!({"v": share.min(1.0), "m": PERCENT}),
                None => w["active"] = json!(false),
            }
        } else if name == RESERVE_TEXTS[0] && reserve == Some(0) {
            w["color"] = colour(RED);
        } else if let (true, Some(reserve), Some(number)) =
            (name == RESERVE_TEXTS[1], reserve, number.as_ref())
        {
            let digits = reserve.to_string().len();
            let zeros = "0".repeat(RESERVE_DIGITS.saturating_sub(digits));
            let font = number["font"]
                .as_str()
                .filter(|f| !f.is_empty())
                .unwrap_or(DEFAULT_FONT);
            let size = number["size"].as_f64().unwrap_or(0.0);
            let advance = font_named(fonts, font)
                .and_then(|f| f.glyphs.iter().find(|g| g.0 == '0'))
                .map_or(0.0, |g| f64::from(g.1) / EM * size);
            w["font"] = json!(font);
            w["size"] = json!(size);
            w["pos"] = json!([-advance * digits as f64, number["pos"][1]]);
            w["alpha"] = json!(ZEROS_STRENGTH);
            w["label"] = json!({"en": zeros, "es": zeros});
            w["color"] = colour(WHITE);
        }
    }
    // what is shown of more than one thing is a guess: the capture does not say which fire mode or kind is selected
    if let (Some(parent), Some(_)) = (mode_box, mode) {
        widgets.push(guess_mark(parent, 1.0));
    }
    let lists = items.map(|i| [&i.throwables, &i.consumables]);
    for (column, list) in ITEM_COLUMNS.iter().zip(lists.into_iter().flatten()) {
        let parent = widgets.iter().position(|w| w["name"] == *column);
        if let (true, Some(parent)) = (list.len() > 1, parent) {
            widgets.push(guess_mark(parent, 0.0));
        }
    }
}

/// The mark of a guess in the top corner of the widget `parent`, the left one with `side` 0 and the right one with 1.
fn guess_mark(parent: usize, side: f64) -> Json {
    let mut mark = holder(
        "",
        parent as i64,
        [GUESS_SIZE, GUESS_SIZE],
        [[side, 0.0]; 2],
        Json::Null,
    );
    mark["kind"] = json!("WidgetText");
    mark["label"] = json!({"en": GUESS_MARK, "es": GUESS_MARK});
    mark["size"] = json!(GUESS_SIZE);
    let [r, g, b] = WHITE;
    mark["color"] = json!([r, g, b, 1.0]);
    mark
}

/// Writes the texts no variable can give: the dashes of a value nobody recorded, the doubt of a count, the keys of the
/// columns; and marks the boxes of the holograms with what is drawn in each.
fn fill_in(widgets: &mut [Json], r: &Readout) {
    let ammo = r.ammo.as_ref();
    let label = |text: String| json!({"en": text, "es": text});
    let mut keys = 0;
    for w in widgets {
        let name = w["name"].as_str().unwrap_or("").to_string();
        let name = name.as_str();
        if COUNT_TEXTS.contains(&name) && ammo.is_some_and(|a| a.rounds.is_none()) {
            w["label"] = label(if name == COUNT_TEXTS[0] {
                UNKNOWN_COUNT.to_string()
            } else {
                String::new()
            });
        } else if RESERVE_TEXTS.contains(&name) && ammo.is_some_and(|a| a.reserve.is_none()) {
            w["label"] = label(if name == RESERVE_TEXTS[0] {
                UNKNOWN_COUNT.to_string()
            } else {
                String::new()
            });
        } else if name == COUNT_TEXTS[0] && ammo.is_some_and(|a| a.fired) {
            if let Some(text) = w["label"]["en"].as_str() {
                w["label"] = label(format!("{text}{DOUBTFUL}"));
            }
        } else if name == KEY_HINT {
            if let Some(key) = KEYS.get(keys) {
                w["label"] = label((*key).to_string());
                keys += 1;
            }
        } else if name == HELD_ENTITY {
            if let Some(held) = &r.held {
                w["entity"] = json!(held);
            }
        } else if let Some(column) = ITEM_COLUMNS.iter().position(|c| *c == name) {
            // the grenade's column comes first, then the consumable's
            let lists = r.items.as_ref().map(|i| [&i.throwables, &i.consumables]);
            if let Some((class, _)) = lists.and_then(|l| l[column].first()) {
                w["entity"] = json!(class);
                w["entityBox"] = json!(ITEM_BOX);
            }
        }
    }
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

/// Makes the panel of the held item fit.  Its ammunition column and the column of grenades and consumables are together wider
/// than the panel: the ammunition one gives up the difference (INFERRED: as a CSS flex item would).  The fire mode's key hint is
/// left out: the key is not recorded, and it would lie over the grenade's key.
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

/// Sets the heading tape and the status row where the screenshots have them.
fn fit_measured(widgets: &mut [Json]) {
    for w in widgets {
        let name = w["name"].as_str().unwrap_or("").to_string();
        if name.starts_with(TAPE_BRACKETS) {
            w["active"] = json!(false);
        } else if name == TAPE_BOX {
            w["pos"][1] = json!(TAPE_DOWN);
        } else if name == STATUS_ROW {
            w["flex"]["main"] = json!(ROW_END);
        } else if name.starts_with(TAPE_MARK) && w["label"].is_null() {
            w["w"]["v"] = json!(TAPE_MARK_LENGTH);
            if !w["bg"].is_null() {
                w["bg"][3] = json!(TAPE_MARK_STRENGTH);
            }
        } else if name.starts_with(TAPE_MARK) {
            w["pos"][0] = json!(TAPE_NUMBER_AT);
            w["size"] = json!(TAPE_NUMBER_SIZE);
        }
    }
}

/// The lines under the heading tape, as boxes of their own on the canvas.
fn header_lines() -> Vec<Json> {
    let centre = CANVAS_SIZE[0] / 2.0;
    let length = (LINE_SIDE[1] - LINE_SIDE[0]) / f64::from(LINE_PIECES);
    let mut parts = vec![(centre - LINE_MIDDLE, 2.0 * LINE_MIDDLE, 0.0, LINE_STRENGTH)];
    for piece in 0..LINE_PIECES {
        let from = LINE_SIDE[0] + f64::from(piece) * length;
        // how far along the side part the middle of the piece is
        let t = (f64::from(piece) + 0.5) / f64::from(LINE_PIECES);
        let (drop, strength) = (LINE_DROP * t * t, LINE_STRENGTH * (1.0 - LINE_FADE * t));
        parts.push((centre + from, length, drop, strength));
        parts.push((centre - from - length, length, drop, strength));
    }
    let mut out = vec![];
    for y in LINE_Y {
        for &(x, width, drop, strength) in &parts {
            let size = [width, LINE_THICKNESS];
            let mut line = holder("", -1, size, [[0.0; 2]; 2], Json::Null);
            line["pos"] = json!([x, y + drop - LINE_THICKNESS / 2.0]);
            let [r, g, b] = LINE_COLOUR;
            line["bg"] = json!([r, g, b, strength]);
            out.push(line);
        }
    }
    out
}

/// The picture of the display `key` as the JSON of `bbcanvas::canvas_json`, with the glyphs of `fonts` its texts need; `None` for a
/// key that is none or records without it.
pub fn hud_json(d: &Dcb, key: &str, loc: TextOf, fonts: &[Font]) -> Option<Json> {
    let mut tags = Vec::new();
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
                if let (Some(ammo), Some(class)) = (&readout.ammo, &readout.held) {
                    tags = fire_modes(d, class);
                    mode_variables(&mut vars, &tags, ammo.switches);
                }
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
        svg_fills: false,
    };
    let mut widgets = lay_out(&ctx, look.layout, drawn)?;
    fit_held_panel(&mut widgets);
    fit_measured(&mut widgets);
    if let Some(readout) = Readout::parse(key) {
        fill_in(&mut widgets, &readout);
        // the modes past the last pip light the last one, as the variables have it
        let mode = readout.ammo.as_ref().and_then(|a| {
            let index = (a.switches as usize).checked_rem(tags.len())?;
            Some(index.min(MAX_MODES - 1))
        });
        fit_weapon_column(
            &mut widgets,
            readout.ammo.as_ref(),
            mode,
            readout.items.as_ref(),
            fonts,
        );
    }
    if drawn.contains(&COMPASS_WIDGET) {
        widgets.extend(header_lines());
    }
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
            drug: Some(0.3),
            wear: Some([0, 14, 250, 0, 0, 0]),
            change: [-1, 0, 0, 1],
            items: None,
            held: None,
            ammo: None,
            lens: false,
        };
        assert_eq!(r.key(), "hud.73.365.x.5.3.0-14-250-0-0-0.dnnu.x.x.x");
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
    fn the_ammunition_is_a_part_of_the_key() {
        let ammo = Ammo {
            rounds: Some(30),
            capacity: None,
            reserve: Some(0),
            switches: 2,
            fired: true,
        };
        let r = Readout {
            held: Some("test_rifle".into()),
            ammo: Some(ammo),
            ..Readout::default()
        };
        assert_eq!(
            r.key(),
            "hud.x.x.x.x.x.x.nnnn.x.x.test_rifle.30-x-0-2-1"
        );
        assert_eq!(Readout::parse(&r.key()), Some(r));
        for bad in [
            "hud.x.x.x.x.x.x.nnnn.x.x.x.30-x-0-2",
            "hud.x.x.x.x.x.x.nnnn.x.x.x.30-x-0-x-1",
            "hud.x.x.x.x.x.x.nnnn.x.x.x.30-x-0-2-2",
        ] {
            assert_eq!(Readout::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_value_nobody_recorded_shows_dashes_and_the_boxes_are_told_what_to_draw() {
        let r = Readout {
            held: Some("test_rifle".into()),
            ammo: Some(Ammo {
                rounds: Some(7),
                fired: true,
                ..Ammo::default()
            }),
            items: Some(Items {
                throwables: vec![],
                consumables: vec![("test_pen".into(), 1)],
            }),
            ..Readout::default()
        };
        let text = |name: &str, en: &str| json!({"name": name, "label": {"en": en, "es": en}});
        let mut widgets = vec![
            text("currentAmmoCount", "7"),
            text("maxAmmoCount", "0"),
            text("greeble_maxAmmoCount", "000"),
            json!({"name": "HeldEntity"}),
            json!({"name": "Throwable"}),
            json!({"name": "Consumable"}),
        ];
        fill_in(&mut widgets, &r);
        assert_eq!(widgets[0]["label"]["en"], "7?");
        assert_eq!(widgets[1]["label"]["en"], UNKNOWN_COUNT);
        assert_eq!(widgets[2]["label"]["en"], "");
        assert_eq!(widgets[3]["entity"], "test_rifle");
        assert_eq!(widgets[4].get("entity"), None);
        assert_eq!(widgets[5]["entity"], "test_pen");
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

    #[test]
    fn the_header_lines_mirror_each_other_and_fade_outwards() {
        let lines = header_lines();
        assert_eq!(lines.len(), 3 * (1 + 2 * LINE_PIECES as usize));
        let span = |w: &Json| {
            let x = w["pos"][0].as_f64().unwrap() - CANVAS_SIZE[0] / 2.0;
            (x, x + w["w"]["v"].as_f64().unwrap())
        };
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        for w in &lines {
            let (from, to) = span(w);
            assert!(lines.iter().any(|m| {
                let other = span(m);
                m["pos"][1] == w["pos"][1] && near(other.0, -to) && near(other.1, -from)
            }));
        }
        let strength = |w: &Json| w["bg"][3].as_f64().unwrap();
        assert!(strength(&lines[1]) > strength(&lines[1 + 2 * (LINE_PIECES as usize - 1)]));
    }

    #[test]
    fn the_tape_and_the_status_row_take_their_measured_places() {
        let mut widgets = vec![
            json!({"name": "HeadingTapeGreeble2", "active": true}),
            json!({"name": "Tick4", "w": {"v": 9.0}, "bg": [1.0, 2.0, 3.0, 0.3]}),
            json!({"name": "TickText5", "pos": [7.0, 42.0], "size": 14.0, "label": {"en": "330"}}),
            json!({"name": "StatusWidgetContainer", "flex": {"main": "Start"}}),
        ];
        fit_measured(&mut widgets);
        assert_eq!(widgets[0]["active"], false);
        assert_eq!(widgets[1]["w"]["v"], TAPE_MARK_LENGTH);
        assert_eq!(widgets[1]["bg"], json!([1.0, 2.0, 3.0, TAPE_MARK_STRENGTH]));
        assert_eq!(widgets[2]["pos"], json!([TAPE_NUMBER_AT, 42.0]));
        assert_eq!(widgets[3]["flex"]["main"], ROW_END);
    }

    #[test]
    fn a_status_at_rest_has_no_box() {
        let v = variables(
            &Readout {
                health: Some(100),
                temperature: Some(36.5),
                hunger: Some(80),
                thirst: Some(80),
                drug: Some(0.0),
                wear: Some([0; 6]),
                ..Readout::default()
            },
            &[],
        );
        let boxed = |v: &HashMap<String, Var>| {
            let mut on: Vec<String> = v
                .keys()
                .filter(|k| k.starts_with("stateattributes/") && k.ends_with("/active"))
                .cloned()
                .collect();
            on.sort();
            on
        };
        assert_eq!(boxed(&v), Vec::<String>::new());
        let drugged = variables(
            &Readout {
                drug: Some(0.3),
                ..Readout::default()
            },
            &[],
        );
        assert_eq!(boxed(&drugged), ["stateattributes/[0009]/active"]);
    }
}

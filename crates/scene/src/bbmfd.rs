//! The picture of a cockpit display (MFD) as data: the game's own display canvas (`M_Eng_MFDContent`, which holds the header and the
//! page) showing one view (`SMFDView`) in the style of a ship maker, with the values nobody gives at their defaults.
//!
//! A screen is named by a key `mfd.<maker>.<view>.<aspect>`: the maker code of the seat's dashboard, the view of the records
//! (`SelfStatus`) and the screen's width over height in hundredths.  The page of each screen comes from the dashboard's
//! `SMFDModeConfig` (`mfd::screen_defaults`).  The annunciator panels over the displays take the same key, with the side of the
//! panel (`AnnL`, `AnnR`, `AnnC`) as the view: the game's annunciator canvas of that side.
//!
//! A key can end in `~` and the values of a ship (see [`Readout`]): the pages then list and count them.  INFERRED: how the
//! values map on the variables the canvases read (the list of part types in the order given, one entry per generator face).
//! The self status page's two fuel gauges are bound to nothing (the game's code fills them): they are given the share of the
//! tanks' room their recorded contents take.

use crate::bbcanvas::Rgba;
use crate::bbcanvas::TextOf;
use crate::bbflat::{doc_json, flatten, palette, style_picture, Ctx, Var};
use crate::bbflat::{style_number, DEFAULT_TEXT_PX};
use crate::bbhud::fonts_of;
use p4k::archive::P4k;
use p4k_formats::dcb::{Dcb, Value};
use p4k_formats::mtl::parse_mtl;
use p4k_formats::swffont::Font;
use serde_json::{json, Value as Json};
use std::collections::HashMap;

/// The start of the key of a display's picture.
pub const KEY_PREFIX: &str = "mfd.";
/// The canvas of a display's content: the header and the page (the screen canvas `M_MFD_Screen` only scales it).
const CONTENT_CANVAS: &str = "BuildingBlocks_Canvas.M_Eng_MFDContent";
const VIEW_PREFIX: &str = "SMFDView.";
const VIEW_ENUM_PREFIX: &str = "eView_";
/// The turret has its own self status view; a seat's display takes the other one.
const TURRET_VIEW: &str = "Turret";
/// The height of the content canvas in its own units; the width follows the screen.
const HEIGHT: f64 = 600.0;
/// Aspects (hundredths) outside this range are not a screen's.
const ASPECTS: std::ops::RangeInclusive<u32> = 25..=600;
/// The palette of a maker with no display style of its own (INFERRED).
const PLAIN_STYLE: &str = "S_GREY_HUD";
const STYLE_PREFIX: &str = "BuildingBlocks_Style.";
/// Binding variables the game's code gives the content canvas.
const VAR_CANVAS: &str = "landscapecanvasguid";
const VAR_VIEW_NAME: &str = "mfdviewname";
const VAR_BACKGROUND: &str = "backgroundenabled";
/// A display is drawn powered (INFERRED: the captures do not say, and a dark screen shows nothing).
const VAR_POWER: &str = "seatdashboard/powerstate";
const POWERED: f64 = 1.0;

/// Before each section of a [`Readout`] in a key.
pub const VALUES_MARK: char = '~';
const SECTION_HULL: char = 'h';
const SECTION_SHIELDS: char = 's';
const SECTION_PARTS: char = 'p';
const SECTION_CLASS: char = 'c';
const SECTION_PIPS: char = 'w';
const SECTION_TANKS: char = 't';
/// The most pips of one system.
const MAX_PIPS: u8 = 64;
/// The widget the game draws the ship's own hologram into, while it runs.
const HOLOGRAM_KIND: &str = "WidgetRuntimeImage";
const HOLOGRAM_NAME: &str = "Own Vehicle Hologram";
/// The battery block of the power page. INFERRED from the game's picture: its name stands over its values, where the
/// records' reversed column would put it under them, and of its two words only the offline one shows.
const BATTERY_BOX: &str = "base_PaddingContainer";
const BATTERY_AROUND: &str = "base_Battery";
const BATTERY_WORDS: &str = "base_MinBatteryAssignment";
const BATTERY_WORD: &str = "Offline Text";
const COLUMN_DOWN: &str = "Column";
/// The maker whose displays the game was seen drawing: the two rules below are taken from its picture alone.
const SEEN_BRAND: &str = "S_MRAI_HUD";
/// The icon under a column of the power page. INFERRED from the game's picture of this maker's: it is drawn in the
/// accent of its texts, not in the second accent the page's shared style names.
const POWER_ICON: &str = "shape_SystemIcon";
const POWER_ICON_COLOUR: &str = "Accent1";
/// The text of a lit light: white, but on the maker seen in the game the colour of the screen behind it, as the panels'
/// font style names.
const LIT_TEXT: Rgba = [255.0, 255.0, 255.0, 1.0];
const LIT_TEXT_COLOUR: &str = "Background";
/// The shader of a surface whose texture is the picture, and the file of a material.
const SURFACE_SHADER: &str = "UIPlane";
const MATERIAL_SUFFIX: &str = ".mtl";
/// The slots of a surface material's picture, the screen's own first.
const SURFACE_SLOTS: [&str; 2] = ["TexSlot9", "TexSlot1"];
/// The picture of a ship's hologram: this, the ship's class and `HOLOGRAM_SUFFIX` (made by `shipsys::outline_svg`).
pub const HOLOGRAM_PREFIX: &str = "hologram:";
pub const HOLOGRAM_SUFFIX: &str = ".svg";
/// The share of its box the hologram's picture takes: the box is taller than the view and the picture would fill it to the
/// edges, where the game's camera leaves room. The shields page leaves more, for the faces around the ship. VIEWER CHOICE.
const HOLOGRAM_SCALE: f64 = 0.8;
const SHIELD_HOLOGRAM_SCALE: f64 = 0.5;
const SHIELDS_VIEW: &str = "Shields";
/// The variable of the shield faces. INFERRED: one entry per face of the generator, front, back, left and right, as the
/// canvases' styles place them.
const SHIELD_CONTROLS: &str = "shieldcontroller/shieldcontrols";
/// The fuel gauges of the self status page: the widget and the attachment types of the tanks it sums.
const FUEL_GAUGES: [(&str, &[&str]); 2] = [
    ("progress_HydrogenFuel", &["FuelTank", "ExternalFuelTank"]),
    ("progress_QuantumFuel", &["QuantumFuelTank"]),
];
/// The self status page shows its fuel gauges in this of its sub-views. INFERRED: the captures do not say which one the pilot
/// chose, and it is chosen only where there is fuel to show.
const VAR_SELF_STATUS_VIEW: &str = "selfstatusview";
const SELF_STATUS_FUEL_VIEW: f64 = 3.0;
/// The box of the fuel gauges and their names. The records centre it on the top edge of a diagram that is itself taller
/// than the view, so the names are off the screen: it is drawn hanging this far below that edge, in canvas units. VIEWER CHOICE.
const FUEL_BOX: &str = "base_IFCSBars";
const FUEL_BOX_DOWN: f64 = 30.0;
/// The colour of a gauge. INFERRED, as for a ring the records give no colour.
const GAUGE_COLOR: &str = "Base";
/// The settings the configuration page lists, by its three lists (flight, gunnery, display), as the localization keys of
/// their names.  INFERRED: the game's code fills the lists; which settings and in what order is not in the records.
const SETTING_LISTS: [&[&str]; 3] = [
    &[
        "ifcs_coupled",
        "ifcs_gravity_compensation",
        "ifcs_precision_mode",
        "ifcs_gsafe",
        "ifcs_boost_disables_gsafe",
        "ifcs_esp_on",
        "lights",
        "light_amplification",
    ],
    &[
        "gunnery_gimbals_locked",
        "gunnery_staggered_firing",
        "gunnery_single_pips",
        "gunnery_lag_pips",
        "gunnery_precision_lines",
        "gunnery_fade_pips",
    ],
    &[
        "dashboard_mfd_casts",
        "dashboard_advanced_hud",
        "dashboard_ui",
        "course_prediction",
    ],
];
const SETTING_KEY_PREFIX: &str = "@ui_mfd_config_";
const SETTINGS_VAR: &str = "uicontroller/configuration";
/// The kind of control of a setting that the list's rows draw as a switch (0 switch, 1 choice, 2 slider).
const SWITCH: f64 = 0.0;
/// The switch of a row, whose position no capture records.
const SWITCH_WIDGET: &str = "toggle_Option";
/// The readouts that hold what no capture records: the ship's emissions and power output.
const UNRECORDED_TEXTS: [&str; 5] = [
    "text_Emitted",
    "text_Ambient",
    "text_CurrentOutputValue",
    "text_TotalOutputValue",
    "text_Health",
];
/// The widgets left out as they only frame a value no capture records: the card of a weapon's rounds, which stays empty
/// beside the readout with their icon, and the fill behind an emitted value, which would hide the mark written on it.
const UNRECORDED_FRAMES: [&str; 2] = ["Card_AmmoAmount", "base_CurrentEmittedTextBackground"];
/// What stands where a value was not recorded.
const NOT_RECORDED: &str = "--";
const TEXT_FIELD_KIND: &str = "WidgetTextField";
/// The shapes behind a header that the styles leave black, where the game shows the screen's own colour.
const BLACK_SHAPES: [&str; 2] = ["shape_Background", "shape_SecondaryBackground"];
const BLACK: [f64; 4] = [0.0, 0.0, 0.0, 1.0];
const CONTAINER_STRUCT: &str = "ResourceContainer";
/// The units of a capacity, each with how many of it make a hundredth of an SCU.
const CAPACITY_UNITS: [(&str, f64); 3] = [
    ("standardCargoUnits", 0.01),
    ("centiSCU", 1.0),
    ("microSCU", 10_000.0),
];
/// A value that was not recorded.
const UNKNOWN: &str = "x";
/// The most parts a readout names.
const MAX_PARTS: usize = 64;
const PERCENT: f64 = 100.0;

/// The values of one ship a display shows: nothing is made up, a value nobody recorded stays `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Readout {
    /// The ship's class, for its hologram.
    pub class: Option<String>,
    /// The pips of each system that is fed, by its key (`engines`, `shields`, `weapons` ...).
    pub pips: Vec<(String, u8)>,
    /// The hull's health in percent.
    pub hull: Option<u8>,
    /// The charge of each shield face, in the generator's own units.
    pub shields: Vec<Option<u32>>,
    /// The fitted parts to list: class name and health in percent.
    pub parts: Vec<(String, Option<u8>)>,
    /// Every fitted fuel tank: class name and what it holds, in hundredths of an SCU.
    pub tanks: Vec<(String, Option<u32>)>,
}

/// `name:value` pairs of a section, `None` when one is not of that shape or there are too many.
fn pairs<T: std::str::FromStr>(body: &str) -> Option<Vec<(String, Option<T>)>> {
    let out: Vec<_> = body
        .split(',')
        .map(|p| {
            p.split_once(':')
                .filter(|(c, _)| word(c))
                .and_then(|(c, v)| Some((c.to_string(), optional(v)?)))
        })
        .collect::<Option<_>>()?;
    (out.len() <= MAX_PARTS).then_some(out)
}

/// The same written.
fn written_pairs<T: ToString>(pairs: &[(String, Option<T>)]) -> String {
    let named = pairs.iter().filter(|(c, _)| word(c)).take(MAX_PARTS);
    named
        .map(|(c, v)| format!("{c}:{}", written(v)))
        .collect::<Vec<_>>()
        .join(",")
}

fn word(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn optional<T: std::str::FromStr>(s: &str) -> Option<Option<T>> {
    if s == UNKNOWN {
        Some(None)
    } else {
        s.parse().ok().map(Some)
    }
}

fn written<T: ToString>(v: &Option<T>) -> String {
    v.as_ref().map_or_else(|| UNKNOWN.to_string(), T::to_string)
}

impl Readout {
    /// The end of a display key that carries these values: empty when there are none.
    pub fn suffix(&self) -> String {
        let mut out = String::new();
        let mut section =
            |id: char, body: String| out.push_str(&format!("{VALUES_MARK}{id}{body}"));
        if let Some(class) = self.class.as_ref().filter(|c| word(c)) {
            section(SECTION_CLASS, class.clone());
        }
        if !self.pips.is_empty() {
            let pips = self.pips.iter().filter(|(c, _)| word(c)).take(MAX_PARTS);
            section(
                SECTION_PIPS,
                pips.map(|(c, n)| format!("{c}:{n}"))
                    .collect::<Vec<_>>()
                    .join(","),
            );
        }
        if self.hull.is_some() {
            section(SECTION_HULL, written(&self.hull));
        }
        if !self.shields.is_empty() {
            section(
                SECTION_SHIELDS,
                self.shields
                    .iter()
                    .map(written)
                    .collect::<Vec<_>>()
                    .join(","),
            );
        }
        if !self.parts.is_empty() {
            section(SECTION_PARTS, written_pairs(&self.parts));
        }
        if !self.tanks.is_empty() {
            section(SECTION_TANKS, written_pairs(&self.tanks));
        }
        out
    }

    /// The values of the sections of a key (the part after the first `~`), `None` for anything else.
    fn parse(sections: &str) -> Option<Readout> {
        let mut r = Readout::default();
        for section in sections.split(VALUES_MARK) {
            let mut chars = section.chars();
            let id = chars.next()?;
            let body = chars.as_str();
            match id {
                SECTION_CLASS => r.class = Some(body.to_string()).filter(|c| word(c)),
                SECTION_PIPS => {
                    r.pips = body
                        .split(',')
                        .map(|p| {
                            p.split_once(':')
                                .filter(|(c, _)| word(c))
                                .and_then(|(c, n)| {
                                    Some((
                                        c.to_string(),
                                        n.parse().ok().filter(|n| *n <= MAX_PIPS)?,
                                    ))
                                })
                        })
                        .collect::<Option<_>>()?;
                    if r.pips.len() > MAX_PARTS {
                        return None;
                    }
                }
                SECTION_HULL => r.hull = optional(body)?,
                SECTION_SHIELDS => {
                    r.shields = body.split(',').map(optional).collect::<Option<_>>()?
                }
                SECTION_PARTS => r.parts = pairs(body)?,
                SECTION_TANKS => r.tanks = pairs(body)?,
                _ => return None,
            }
        }
        Some(r)
    }
}

/// Whether a character can be in the maker of a key (a manufacturer record's name: `AEGS`, `RSI_2025`).
fn maker_char(c: char) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'
}

/// The parts of a display key: maker, view and aspect in hundredths.
pub fn parse_key(key: &str) -> Option<(&str, &str, u32)> {
    let key = key
        .split_once(VALUES_MARK)
        .map_or(key, |(screen, _)| screen);
    let mut it = key.strip_prefix(KEY_PREFIX)?.split('.');
    let (maker, view, aspect) = (it.next()?, it.next()?, it.next()?.parse().ok()?);
    let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric());
    (it.next().is_none()
        && maker.chars().all(maker_char)
        && word(view)
        && ASPECTS.contains(&aspect))
    .then_some((maker, view, aspect))
}

/// The key of a display's picture (see the module doc).
pub fn key(maker: &str, view: &str, aspect: f64) -> String {
    let hundredths = ((aspect * 100.0).round() as u32).clamp(*ASPECTS.start(), *ASPECTS.end());
    let maker: String = maker.chars().filter(|c| maker_char(*c)).collect();
    format!("{KEY_PREFIX}{maker}.{view}.{hundredths}")
}

/// Width over height of a screen as it lies in the model, measured along the texture axes of its first triangle with an area in both;
/// `None` when there is none. `span` is the size of the screen's rectangle in texture coordinates.
pub fn quad_aspect(
    triangles: impl Iterator<Item = ([[f64; 3]; 3], [[f64; 2]; 3])>,
    span: [f64; 2],
) -> Option<f64> {
    for (p, t) in triangles {
        let (du1, dv1, du2, dv2) = (
            t[1][0] - t[0][0],
            t[1][1] - t[0][1],
            t[2][0] - t[0][0],
            t[2][1] - t[0][1],
        );
        let det = du1 * dv2 - du2 * dv1;
        if det.abs() < 1e-9 {
            continue;
        }
        let axis = |a: f64, b: f64| {
            (0..3)
                .map(|k| (a * (p[1][k] - p[0][k]) + b * (p[2][k] - p[0][k])) / det)
                .map(|x| x * x)
                .sum::<f64>()
                .sqrt()
        };
        let (u, v) = (axis(dv2, -dv1) * span[0], axis(-du2, du1) * span[1]);
        if u > 0.0 && v > 0.0 {
            return Some(u / v);
        }
    }
    None
}

/// The name key and the canvas record name of the view record of `view`.
fn view_of(d: &Dcb, view: &str) -> Option<(String, String)> {
    let wanted = format!("{VIEW_ENUM_PREFIX}{view}");
    let mut found: Vec<usize> = d.find_records(VIEW_PREFIX, false);
    found.sort_by_key(|&r| {
        d.record_name(r)
            .map(|n| (n.contains(TURRET_VIEW), n.into_owned()))
            .unwrap_or_default()
    });
    found.into_iter().find_map(|r| {
        let data = d
            .record(r)
            .ok()
            .and_then(|rec| d.record_data(&rec, 2).ok())?;
        if data.get("viewType").and_then(Value::as_str) != Some(wanted.as_str()) {
            return None;
        }
        let name = data.get("name").and_then(Value::as_str)?.to_string();
        let canvas = match data.get("landscapeCanvas")? {
            Value::Ref(_, guid) => (0..d.n_rec).find(|&i| {
                d.record_guid_bytes(i)
                    .is_ok_and(|b| p4k_formats::dcb::guid_str(b) == *guid)
            })?,
            _ => return None,
        };
        Some((name, d.record_name(canvas).ok()?.into_owned()))
    })
}

/// A part as the pages list it: the type of its attachment and the key of its name.
struct Item {
    kind: String,
    name: String,
    health: Option<u8>,
    /// The charge a shield generator holds at most.
    shield: Option<f64>,
}

const ENTITY_PREFIX: &str = "EntityClassDefinition.";
const ATTACH_STRUCT: &str = "SAttachableComponentParams";
const SHIELD_STRUCT: &str = "SCItemShieldGeneratorParams";
/// The localization keys of the names of the attachment types.
const EMPTY_TEXT_KEY: &str = "@LOC_EMPTY";
const TYPE_KEY_PREFIX: &str = "@item_Type";
/// How deep an entity record is decoded to reach the name in its attachment definition.
const ENTITY_DEPTH: usize = 6;

/// The components of the entity class `class`, decoded deep enough to reach its attachment definition.
pub(crate) fn components_of(d: &Dcb, class: &str) -> Option<Vec<Value>> {
    let rec = d
        .find_records(&format!("{ENTITY_PREFIX}{class}"), true)
        .first()
        .copied()?;
    let data = d
        .record(rec)
        .ok()
        .and_then(|r| d.record_data(&r, ENTITY_DEPTH).ok())?;
    Some(data.get("Components")?.as_list()?.to_vec())
}

/// The attachment definition among the components of an entity class.
pub(crate) fn attach_def(components: &[Value]) -> Option<&Value> {
    components
        .iter()
        .find(|c| c.as_obj().is_some_and(|o| o.struct_name == ATTACH_STRUCT))?
        .get("AttachDef")
}

fn item_of(d: &Dcb, class: &str, health: Option<u8>) -> Option<Item> {
    let components = components_of(d, class)?;
    let component = |name: &str| {
        components
            .iter()
            .find(|c| c.as_obj().is_some_and(|o| o.struct_name == name))
    };
    let attach = attach_def(&components)?;
    let shield = component(SHIELD_STRUCT)
        .and_then(|c| c.get("MaxShieldHealth"))
        .and_then(Value::as_f64);
    let kind = attach.get("Type").and_then(Value::as_str)?.to_string();
    let written = |k: &str| {
        attach
            .get("Localization")
            .and_then(|l| l.get(k))
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty() && *k != EMPTY_TEXT_KEY)
    };
    let name = written("ShortName")
        .or_else(|| written("Name"))?
        .to_string();
    Some(Item {
        kind,
        name,
        health,
        shield,
    })
}

/// A text for a list, in both languages; the key itself when it has no text.
fn lit(loc: TextOf, key: &str) -> Var {
    let [en, es] = loc(key).unwrap_or_default();
    let en = if en.is_empty() {
        key.trim_start_matches('@').to_string()
    } else {
        en
    };
    let es = if es.is_empty() { en.clone() } else { es };
    Var::Lit(crate::bbflat::both(&en, &es))
}

/// The systems in the order the power page shows them (INFERRED), each with the icon of its column (the engines have no
/// common icon in the records' vector pictures).
const POWER_COLUMNS: [(&str, &str); 7] = [
    ("weapons", "icon_common_weapon_gun"),
    ("engines", ""),
    ("shields", "icon_common_generator_shield"),
    ("radar", "icon_common_radar"),
    ("tractor", "icon_common_tractor_static"),
    ("mining", "icon_common_mining"),
    ("salvage", "icon_common_salvage"),
];
const COMMON_ICONS: &str = "UI/Textures/Vector/General/CommonIcons/";
/// The height of a pip and the room between two, in canvas units: the game's code gives them. INFERRED.
const PIP_HEIGHT: f64 = 30.0;
const PIP_SPACING: f64 = 4.0;

/// The variables of the power page: a column of pips for each system the distribution feeds.
fn power_vars(pips: &[(String, u8)]) -> Vec<(String, Var)> {
    const POWER: &str = "resourcenetworkui/powermanagement";
    let columns: Vec<(&str, u8)> = POWER_COLUMNS
        .iter()
        .filter_map(|(system, icon)| {
            pips.iter()
                .find(|(s, n)| s == system && *n > 0)
                .map(|(_, n)| (*icon, *n))
        })
        .collect();
    let longest = columns.iter().map(|(_, n)| *n).max().unwrap_or(0);
    let mut vars = vec![
        (
            format!("{POWER}/systemlist"),
            Var::Num(columns.len() as f64),
        ),
        (
            format!("{POWER}/pipslengthmax"),
            Var::Num(f64::from(longest)),
        ),
        ("_pipheight".to_string(), Var::Num(PIP_HEIGHT)),
        ("_pipspacing".to_string(), Var::Num(PIP_SPACING)),
    ];
    for (i, (icon, n)) in columns.iter().enumerate() {
        let at = format!("{POWER}/systemlist/[{i:04}]");
        if !icon.is_empty() {
            vars.push((
                format!("{at}/itemicon"),
                Var::Str(format!("{COMMON_ICONS}{icon}.svg")),
            ));
        }
        vars.push((format!("{at}/piplist"), Var::Num(f64::from(*n))));
        for pip in 0..*n {
            vars.push((format!("{at}/piplist/[{pip:04}]/pipamount"), Var::Num(1.0)));
        }
    }
    vars
}

/// The room of the container of the entity class `class`, in hundredths of an SCU, and its attachment type.
fn tank_of(d: &Dcb, class: &str) -> Option<(String, f64)> {
    let components = components_of(d, class)?;
    let kind = attach_def(&components)?
        .get("Type")
        .and_then(Value::as_str)?;
    let capacity = components
        .iter()
        .find(|c| {
            c.as_obj()
                .is_some_and(|o| o.struct_name == CONTAINER_STRUCT)
        })?
        .get("capacity")?;
    let centi = CAPACITY_UNITS.iter().find_map(|(unit, each)| {
        let amount = capacity.get(unit).and_then(Value::as_f64)?;
        Some(amount / each)
    })?;
    Some((kind.to_string(), centi))
}

/// A fitted tank: its attachment type and room (`None` for an unknown class), and what it holds in the room's unit.
type Tank = (Option<(String, f64)>, Option<u32>);

/// The share of the room of the tanks of each gauge that is filled, `None` for a gauge with no tank or with one whose
/// contents or room are not known.
fn gauge_shares(tanks: &[Tank]) -> [Option<f64>; 2] {
    // a tank of an unknown class could be of either kind
    if tanks.iter().any(|(tank, _)| tank.is_none()) {
        return [None; 2];
    }
    FUEL_GAUGES.map(|(_, kinds)| {
        let mut sum = None;
        for (tank, held) in tanks {
            let (kind, room) = tank.as_ref()?;
            if !kinds.contains(&kind.as_str()) {
                continue;
            }
            let (all_held, all_room) = sum.unwrap_or((0.0, 0.0));
            sum = Some((all_held + f64::from((*held)?), all_room + room));
        }
        sum.filter(|(_, room)| *room > 0.0)
            .map(|(held, room)| (held / room).clamp(0.0, 1.0))
    })
}

/// The share of the hydrogen and of the quantum fuel tanks' room that their recorded contents (class and hundredths of an
/// SCU) take, as the self status page's gauges show it.
pub fn fuel_shares(d: &Dcb, tanks: &[(String, Option<u32>)]) -> [Option<f64>; 2] {
    let tanks: Vec<_> = tanks
        .iter()
        .map(|(class, held)| (tank_of(d, class), *held))
        .collect();
    gauge_shares(&tanks)
}

/// The palette of a maker's cockpit displays, and the style it comes from: the plain one for a maker with none.
pub(crate) fn maker_palette(d: &Dcb, maker: &str) -> (HashMap<&'static str, Rgba>, String) {
    let own = style_of(d, maker).unwrap_or_else(|| format!("S_{maker}_HUD"));
    let pal = palette(d, &format!("{STYLE_PREFIX}{own}"));
    if !pal.is_empty() {
        return (pal, own);
    }
    let pal = palette(d, &format!("{STYLE_PREFIX}{PLAIN_STYLE}"));
    (pal, PLAIN_STYLE.to_string())
}

/// The rows of the configuration page: the settings' names, with no position for their switches.
fn setting_vars(loc: TextOf) -> Vec<(String, Var)> {
    let mut vars = vec![];
    for (list, keys) in SETTING_LISTS.iter().enumerate() {
        let at = format!("{SETTINGS_VAR}{}", list + 1);
        vars.push((at.clone(), Var::Num(keys.len() as f64)));
        for (i, key) in keys.iter().enumerate() {
            let row = format!("{at}/[{i:04}]");
            vars.push((
                format!("{row}/displayname"),
                lit(loc, &format!("{SETTING_KEY_PREFIX}{key}")),
            ));
            vars.push((format!("{row}/widgettype"), Var::Num(SWITCH)));
        }
    }
    vars
}

/// The variables of the lists and numbers a readout fills.
fn readout_vars(d: &Dcb, r: &Readout, loc: TextOf) -> HashMap<String, Var> {
    let mut vars = HashMap::new();
    let mut set = |name: String, v: Var| vars.insert(name, v);
    if !r.pips.is_empty() {
        for (name, v) in power_vars(&r.pips) {
            set(name, v);
        }
    }
    if let Some(h) = r.hull {
        set("health/ratio".into(), Var::Num(f64::from(h) / PERCENT));
    }
    if !r.shields.is_empty() {
        const CONTROLS: &str = SHIELD_CONTROLS;
        set(CONTROLS.into(), Var::Num(r.shields.len() as f64));
        for (i, face) in r.shields.iter().enumerate() {
            if let Some(face) = face {
                set(
                    format!("{CONTROLS}/[{i:04}]/shieldlevel"),
                    Var::Num(f64::from(*face)),
                );
            }
        }
        if r.shields.iter().any(Option::is_some) {
            set(
                "shieldcontroller/overalllevel".into(),
                Var::Num(r.shields.iter().flatten().map(|&f| f64::from(f)).sum()),
            );
        }
    }
    let items: Vec<Item> = r
        .parts
        .iter()
        .filter_map(|(c, h)| item_of(d, c, *h))
        .collect();
    let capacity: f64 = items.iter().filter_map(|i| i.shield).sum();
    if capacity > 0.0 && !r.shields.is_empty() {
        set(
            "shieldcontroller/overalllevelmax".into(),
            Var::Num(capacity),
        );
    }
    let mut kinds: Vec<&str> = vec![];
    for i in &items {
        if !kinds.contains(&i.kind.as_str()) {
            kinds.push(&i.kind);
        }
    }
    const HEADERS: &str = "uicontroller/diagnostics/headerlist";
    set(HEADERS.into(), Var::Num(kinds.len() as f64));
    for (k, kind) in kinds.iter().enumerate() {
        let at = format!("{HEADERS}/[{k:04}]");
        set(
            format!("{at}/typename"),
            lit(loc, &format!("{TYPE_KEY_PREFIX}{kind}")),
        );
        // no power state is recorded: -1 hides the on/off button
        set(format!("{at}/isonline"), Var::Num(-1.0));
        let of: Vec<&Item> = items.iter().filter(|i| i.kind == *kind).collect();
        set(format!("{at}/itemlist"), Var::Num(of.len() as f64));
        for (n, item) in of.iter().enumerate() {
            let at = format!("{at}/itemlist/[{n:04}]");
            set(format!("{at}/displayname"), lit(loc, &item.name));
            set(format!("{at}/isonline"), Var::Num(-1.0));
            if let Some(h) = item.health {
                set(
                    format!("{at}/healthratio"),
                    Var::Num(f64::from(h) / PERCENT),
                );
            }
        }
    }
    let guns: Vec<&Item> = items.iter().filter(|i| i.kind == "WeaponGun").collect();
    const GUNS: &str = "newweaponcontroller/guns";
    set(GUNS.into(), Var::Num(guns.len() as f64));
    for (n, gun) in guns.iter().enumerate() {
        set(format!("{GUNS}/[{n:04}]/shortname"), lit(loc, &gun.name));
    }
    vars
}

/// The annunciator panels, by the page `mfd::canvas_kind` gives them, each with its canvas.  INFERRED: a dashboard that names a
/// canvas of its own for a side is drawn with the common one of that side, in the maker's style.
const ANNUNCIATORS: [(&str, &str); 3] = [
    (
        "AnnL",
        "BuildingBlocks_Canvas.H_Eng_Annunciator_Master_Left",
    ),
    (
        "AnnR",
        "BuildingBlocks_Canvas.H_Eng_Annunciator_Master_Right",
    ),
    (
        "AnnC",
        "BuildingBlocks_Canvas.H_Eng_Annunciator_Master_Combined",
    ),
];
/// The width the annunciator canvases are made for; a panel's height follows its screen.
const ANNUNCIATOR_WIDTH: f64 = 1920.0;
/// The lights of the panels that a readout says something of, by the localization key of their label, each with the system
/// whose pips light it (`None`: any system's).  INFERRED: the game's code lights them; no capture records the lights.
const LIGHTS: [(&str, Option<&str>); 5] = [
    ("@hud_Pwr", None),
    ("@flightHUD_Label_WPN", Some("weapons")),
    ("@hud_Thr", Some("engines")),
    ("@hud_Shld", Some("shields")),
    ("@hud_Radar", Some("radar")),
];
/// The canvas of one light of a panel and its style of the label's font.
const LIGHT_CANVAS: &str = "BuildingBlocks_Canvas.H_Eng_Annunciator";
const LIGHT_FONT_STYLE: &str = "Font Style";
/// The pictures of a light, as a maker's style names them: the lit one, and what an unlit one has instead.
const LIGHT_ON: &str = "_Annunciator_On.";
const LIGHT_OFF: &str = "_Annunciator_Off.";

/// The view of the display key of a seat's screen of `kind` showing `page` (`mfd::screen_kinds`), `None` for a screen
/// that no display canvas draws.
pub fn screen_view(kind: &str, page: &str) -> Option<&'static str> {
    match kind {
        "mfd" => crate::mfd::page_view(page),
        "annunciator" => ANNUNCIATORS
            .iter()
            .find(|(side, _)| *side == page)
            .map(|(side, _)| *side),
        _ => None,
    }
}

/// Whether a light is on by what a readout says; `None` when it says nothing of it.
fn lit_by(label: &str, pips: &[(String, u8)]) -> Option<bool> {
    let (_, system) = LIGHTS.iter().find(|(key, _)| *key == label)?;
    let mut said = pips
        .iter()
        .filter(|(s, _)| system.is_none_or(|wanted| s == wanted))
        .peekable();
    said.peek()?;
    Some(said.any(|(_, n)| *n > 0))
}

/// Whether the widget `i` is `around` or inside it.
fn inside(widgets: &[Json], mut i: usize, around: usize) -> bool {
    loop {
        if i == around {
            return true;
        }
        match widgets[i]["parent"].as_u64() {
            Some(p) if (p as usize) < i => i = p as usize,
            _ => return false,
        }
    }
}

/// Shows each light of an annunciator panel as the readout has it: on, off, or (nothing recorded) as its name alone.
fn light_annunciators(widgets: &mut [Json], pips: &[(String, u8)], text: Rgba) {
    // each light is one box, which holds its label and its picture
    let lights: Vec<(usize, Option<bool>)> = widgets
        .iter()
        .filter_map(|w| {
            let label = w["label"]["key"].as_str()?;
            Some((w["parent"].as_u64()? as usize, lit_by(label, pips)))
        })
        .collect();
    for i in 0..widgets.len() {
        let Some(&(_, lit)) = lights
            .iter()
            .find(|(around, _)| inside(widgets, i, *around))
        else {
            continue;
        };
        let art = widgets[i]["image"]
            .as_str()
            .filter(|p| p.contains(LIGHT_ON));
        if let Some(path) = art.map(str::to_string) {
            match lit {
                Some(true) => {}
                Some(false) => widgets[i]["image"] = json!(path.replace(LIGHT_ON, LIGHT_OFF)),
                None => widgets[i]["active"] = json!(false),
            }
            // the maker's picture draws the light's outline: the plain box around it is not shown
            if let Some(frame) = widgets[i]["parent"].as_u64() {
                widgets[frame as usize]["border"] = Json::Null;
            }
        }
        if lit == Some(true) && widgets[i].get("label").is_some() {
            widgets[i]["color"] = json!(text);
        }
    }
}

/// Gives the labels of the lights the size the maker's style names where the text fell back to the plain size: the style
/// leaves the text sized to its box, and the size it names is taken for what comes of that (INFERRED).
fn size_light_labels(ctx: &Ctx, widgets: &mut [Json]) {
    let Some(px) = style_number(ctx, LIGHT_CANVAS, LIGHT_FONT_STYLE, "FontSize") else {
        return;
    };
    for w in widgets
        .iter_mut()
        .filter(|w| w.get("label").is_some() && w["size"].as_f64() == Some(DEFAULT_TEXT_PX))
    {
        w["size"] = json!(px);
    }
}

/// The picture of an annunciator panel as `mfd_json` gives a display.
fn annunciator_json(
    d: &Dcb,
    key: &str,
    (maker, aspect): (&str, u32),
    canvas: &str,
    pips: &[(String, u8)],
    loc: TextOf,
    fonts: &[Font],
) -> Option<Json> {
    let content = d.find_records(canvas, true).first().copied()?;
    let (pal, brand) = maker_palette(d, maker);
    let aspect = f64::from(aspect) / 100.0;
    let ctx = Ctx {
        d,
        loc,
        brand: brand.clone(),
        palette: pal,
        vars: HashMap::from([
            (VAR_BACKGROUND.to_string(), Var::Bool(true)),
            (VAR_POWER.to_string(), Var::Num(POWERED)),
        ]),
        deep_styles: false,
        looks: true,
        aspect,
        library_rows: false,
        inventory: false,
        svg_fills: false,
    };
    let mut widgets = flatten(&ctx, content);
    let seen = ctx
        .palette
        .get(LIT_TEXT_COLOUR)
        .filter(|_| brand == SEEN_BRAND);
    light_annunciators(&mut widgets, pips, seen.copied().unwrap_or(LIT_TEXT));
    size_light_labels(&ctx, &mut widgets);
    let glyphs = fonts_of(&mut widgets, fonts);
    let size = [ANNUNCIATOR_WIDTH, (ANNUNCIATOR_WIDTH / aspect).round()];
    let mut doc = doc_json(&ctx, key, canvas, &brand, size, widgets, "");
    doc["fonts"] = json!(glyphs);
    Some(doc)
}

/// The page bar, and its style that gives a maker's picture to the arrows of the buttons.
const HEADER_CANVAS: &str = "BuildingBlocks_Canvas.GEN_MC_S_Header";
const ARROW_STYLE: &str = "PreviousNextWidget";
/// The plain arrows of the page bar's buttons, and whether the maker's one is turned about for each.
const PLAIN_ARROWS: [(&str, bool); 2] = [
    ("arrow_carat_left.svg", true),
    ("arrow_carat_right.svg", false),
];
/// The buttons of the page bar: other arrows of a page keep their picture.
const PAGE_ARROWS: [&str; 2] = ["icon_Previous", "icon_Next"];

/// The page bar's arrows as the maker's picture, which points right.
fn maker_arrows(widgets: &mut [Json], arrow: &str) {
    for w in widgets
        .iter_mut()
        .filter(|w| PAGE_ARROWS.iter().any(|n| w["name"] == *n))
    {
        let image = w["image"].as_str().unwrap_or("");
        let Some((_, turned)) = PLAIN_ARROWS
            .iter()
            .find(|(plain, _)| image.ends_with(plain))
        else {
            continue;
        };
        w["image"] = json!(arrow);
        w["flip"] = json!([turned, turned]);
    }
}

/// Puts the battery block in the order the game shows it (see [`BATTERY_BOX`]).
fn order_battery(widgets: &mut [Json]) {
    let around = |widgets: &[Json], name: &str| widgets.iter().position(|w| w["name"] == name);
    let Some(battery) = around(widgets, BATTERY_AROUND) else {
        return;
    };
    let words = around(widgets, BATTERY_WORDS);
    for i in battery..widgets.len() {
        if !inside(widgets, i, battery) {
            continue;
        }
        if widgets[i]["name"] == BATTERY_BOX {
            widgets[i]["flex"]["dir"] = json!(COLUMN_DOWN);
        }
        let other_word = words.is_some_and(|words| inside(widgets, i, words))
            && widgets[i].get("label").is_some()
            && widgets[i]["name"] != BATTERY_WORD;
        if other_word {
            widgets[i]["active"] = json!(false);
        }
    }
}

/// The texture a surface of the material `path` shows (see `bbflat`'s primitive pictures): `None` for a material that is
/// not such a surface or cannot be read.
pub fn material_picture(p4k: &P4k, path: &str) -> Option<String> {
    let entry = p4k.find_path(path, MATERIAL_SUFFIX)?;
    let materials = parse_mtl(&p4k.read(entry).ok()?).ok()?;
    let surface = materials.into_iter().find(|m| m.shader == SURFACE_SHADER)?;
    SURFACE_SLOTS
        .iter()
        .find_map(|slot| surface.texture(slot))
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

/// The picture of the display `key` as the JSON of `bbcanvas::canvas_json`, `None` for a key or a view the records do not have.
pub fn mfd_json(d: &Dcb, key: &str, loc: TextOf, fonts: &[Font]) -> Option<Json> {
    let (maker, view, aspect) = parse_key(key)?;
    let readout = match key.split_once(VALUES_MARK) {
        Some((_, sections)) => Readout::parse(sections)?,
        None => Readout::default(),
    };
    if let Some((_, canvas)) = ANNUNCIATORS.iter().find(|(side, _)| *side == view) {
        let screen = (maker, aspect);
        return annunciator_json(d, key, screen, canvas, &readout.pips, loc, fonts);
    }
    let (name, canvas) = view_of(d, view)?;
    let content = d.find_records(CONTENT_CANVAS, true).first().copied()?;
    let (pal, brand) = maker_palette(d, maker);
    let mut vars = HashMap::from([
        (VAR_CANVAS.to_string(), Var::Str(canvas)),
        (VAR_VIEW_NAME.to_string(), Var::Str(name)),
        (VAR_BACKGROUND.to_string(), Var::Bool(true)),
        (VAR_POWER.to_string(), Var::Num(POWERED)),
    ]);
    vars.extend(setting_vars(loc));
    vars.extend(readout_vars(d, &readout, loc));
    let gauges = fuel_shares(d, &readout.tanks);
    if gauges.iter().any(Option::is_some) {
        vars.insert(
            VAR_SELF_STATUS_VIEW.to_string(),
            Var::Num(SELF_STATUS_FUEL_VIEW),
        );
    }
    let ctx = Ctx {
        d,
        loc,
        brand: brand.clone(),
        palette: pal,
        vars,
        deep_styles: false,
        looks: true,
        aspect: f64::from(aspect) / 100.0,
        library_rows: false,
        inventory: false,
        svg_fills: false,
    };
    let mut widgets = flatten(&ctx, content);
    for w in widgets.iter_mut().filter(|w| w["name"] == FUEL_BOX) {
        w["pivot"] = json!([w["pivot"][0], 0.0]);
        w["pos"] = json!([w["pos"][0], FUEL_BOX_DOWN]);
    }
    for ((name, _), share) in FUEL_GAUGES.iter().zip(gauges) {
        let Some(share) = share else { continue };
        for w in widgets.iter_mut().filter(|w| w["name"] == *name) {
            w["meter"] = json!({"progress": share, "color": ctx.palette.get(GAUGE_COLOR)});
        }
    }
    order_battery(&mut widgets);
    if brand == SEEN_BRAND {
        let colour = ctx.palette.get(POWER_ICON_COLOUR).copied();
        for w in widgets
            .iter_mut()
            .filter(|w| w["name"] == POWER_ICON && !w["color"].is_null())
        {
            w["color"] = json!(colour);
        }
    }
    mark_unrecorded(&mut widgets, ctx.palette.get(GAUGE_COLOR).copied());
    if let Some(arrow) = style_picture(&ctx, HEADER_CANVAS, ARROW_STYLE) {
        maker_arrows(&mut widgets, &arrow);
    }
    for w in widgets
        .iter_mut()
        .filter(|w| BLACK_SHAPES.iter().any(|n| w["name"] == *n) && w["bg"] == json!(BLACK))
    {
        w["bg"] = Json::Null;
    }
    if let Some(class) = &readout.class {
        let base = ctx.palette.get("Base").copied();
        for w in widgets
            .iter_mut()
            .filter(|w| w["kind"] == HOLOGRAM_KIND && w["name"] == HOLOGRAM_NAME)
        {
            w["image"] = json!(format!("{HOLOGRAM_PREFIX}{class}{HOLOGRAM_SUFFIX}"));
            w["color"] = json!(base);
            w["contain"] = json!(true);
            let scale = if view.eq_ignore_ascii_case(SHIELDS_VIEW) {
                SHIELD_HOLOGRAM_SCALE
            } else {
                HOLOGRAM_SCALE
            };
            w["scale"] = json!([scale, scale]);
        }
    }
    let glyphs = fonts_of(&mut widgets, fonts);
    let mut doc = doc_json(
        &ctx,
        key,
        CONTENT_CANVAS,
        &brand,
        [(HEIGHT * f64::from(aspect) / 100.0).round(), HEIGHT],
        widgets,
        "",
    );
    doc["fonts"] = json!(glyphs);
    Some(doc)
}

/// Writes that a value was not recorded where a page would show one, or a switch in one of its two positions.
fn mark_unrecorded(widgets: &mut [Json], colour: Option<Rgba>) {
    let dash =
        json!({"key": "", "en": NOT_RECORDED, "es": NOT_RECORDED, "style": "", "upper": false});
    let mut switches = vec![];
    for w in widgets
        .iter_mut()
        .filter(|w| UNRECORDED_FRAMES.iter().any(|n| w["name"] == *n))
    {
        w["active"] = json!(false);
    }
    for (i, w) in widgets.iter_mut().enumerate() {
        let switch = w["name"] == SWITCH_WIDGET;
        let empty = UNRECORDED_TEXTS.iter().any(|n| w["name"] == *n) && w.get("label").is_none();
        if !(switch || empty) {
            continue;
        }
        w["kind"] = json!(TEXT_FIELD_KIND);
        w["label"] = dash.clone();
        w["color"] = json!(colour);
        w["textAlign"] = json!("Center");
        for key in ["image", "bg", "border"] {
            w[key] = Json::Null;
        }
        if switch {
            switches.push(i as i64);
        }
    }
    // the parts of a switch are inside it, and the parents come first
    for (i, w) in widgets.iter_mut().enumerate() {
        if switches.contains(&w["parent"].as_i64().unwrap_or(-1)) {
            w["active"] = json!(false);
            switches.push(i as i64);
        }
    }
}

const MANUFACTURER_PREFIX: &str = "SCItemManufacturer.";
const MANUFACTURER_STYLE: &str = "BuildingBlocksStyle";

/// The name of the style record the screens of a manufacturer's records are drawn in (`SCItemManufacturer.RSI_2025` ->
/// `S_RSI_HUD_2025`), `None` for a manufacturer without one.
pub(crate) fn style_of(d: &Dcb, maker: &str) -> Option<String> {
    let rec = d
        .find_records(&format!("{MANUFACTURER_PREFIX}{maker}"), true)
        .first()
        .copied()?;
    let data = d.record(rec).ok().and_then(|r| d.record_data(&r, 1).ok())?;
    let Value::Ref(_, guid) = data.get(MANUFACTURER_STYLE)? else {
        return None;
    };
    let style = (0..d.n_rec).find(|&i| {
        d.record_guid_bytes(i)
            .is_ok_and(|b| p4k_formats::dcb::guid_str(b) == *guid)
    })?;
    let name = d.record_name(style).ok()?;
    Some(name.rsplit('.').next().unwrap_or("").to_string()).filter(|n| !n.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_keeps_the_name_of_the_makers_record() {
        let k = key("RSI_2025", "Shields", 1.33);
        assert_eq!(parse_key(&k), Some(("RSI_2025", "Shields", 133)));
    }

    #[test]
    fn the_configuration_page_lists_each_tabs_settings() {
        let vars: std::collections::HashMap<_, _> = setting_vars(&|_| None).into_iter().collect();
        for (list, keys) in SETTING_LISTS.iter().enumerate() {
            let at = format!("{SETTINGS_VAR}{}", list + 1);
            assert!(matches!(vars.get(&at), Some(Var::Num(n)) if *n == keys.len() as f64));
            assert!(vars.contains_key(&format!("{at}/[0000]/displayname")));
        }
    }

    #[test]
    fn what_no_capture_records_is_marked() {
        let mut widgets = vec![
            json!({"name": SWITCH_WIDGET, "parent": -1}),
            json!({"name": "thumb", "parent": 0}),
            json!({"name": UNRECORDED_TEXTS[0], "parent": -1}),
            json!({"name": UNRECORDED_FRAMES[0], "parent": -1}),
        ];
        mark_unrecorded(&mut widgets, None);
        assert_eq!(widgets[0]["label"]["en"], NOT_RECORDED);
        assert_eq!(widgets[1]["active"], json!(false));
        assert_eq!(widgets[2]["label"]["es"], NOT_RECORDED);
        assert_eq!(widgets[3]["active"], json!(false));
    }

    #[test]
    fn an_annunciator_screen_has_the_side_as_its_view() {
        assert_eq!(screen_view("annunciator", "AnnL"), Some("AnnL"));
        assert_eq!(screen_view("annunciator", "Weapons"), None);
        assert_eq!(screen_view("instrument", ""), None);
        let k = key("MRAI", "AnnR", 5.0);
        assert_eq!(parse_key(&k), Some(("MRAI", "AnnR", 500)));
    }

    #[test]
    fn a_light_is_on_off_or_unknown_by_the_pips() {
        let light = |label: &str, at: usize| {
            vec![
                json!({"parent": -1}),
                json!({"parent": at, "border": {}}),
                json!({"parent": at + 1, "image": "UI/X_Annunciator_On.tif"}),
                json!({"parent": at, "label": {"key": label}}),
            ]
        };
        let pips = [("weapons".to_string(), 4), ("shields".to_string(), 0)];
        let mut on = light("@flightHUD_Label_WPN", 0);
        light_annunciators(&mut on, &pips, LIT_TEXT);
        assert_eq!(on[2]["image"], "UI/X_Annunciator_On.tif");
        assert_eq!(on[1]["border"], Json::Null);
        assert_eq!(on[3]["color"], json!(LIT_TEXT));
        let mut off = light("@hud_Shld", 0);
        light_annunciators(&mut off, &pips, LIT_TEXT);
        assert_eq!(off[2]["image"], "UI/X_Annunciator_Off.tif");
        assert!(off[3].get("color").is_none());
        let mut unknown = light("@hud_Thr", 0);
        light_annunciators(&mut unknown, &pips, LIT_TEXT);
        assert_eq!(unknown[2]["active"], json!(false));
        assert_eq!(lit_by("@hud_Pwr", &pips), Some(true));
        assert_eq!(lit_by("@hud_Pwr", &[]), None);
    }

    #[test]
    fn the_power_page_has_a_column_for_each_system_fed() {
        let pips = [
            ("shields".to_string(), 2),
            ("weapons".to_string(), 3),
            ("mining".to_string(), 0),
        ];
        let vars: std::collections::HashMap<_, _> = power_vars(&pips).into_iter().collect();
        let num = |name: &str| match vars.get(&format!("resourcenetworkui/powermanagement/{name}"))
        {
            Some(Var::Num(n)) => Some(*n),
            _ => None,
        };
        assert_eq!(
            (num("systemlist"), num("pipslengthmax")),
            (Some(2.0), Some(3.0)),
            "a system without pips has no column"
        );
        assert_eq!(
            (
                num("systemlist/[0000]/piplist"),
                num("systemlist/[0001]/piplist")
            ),
            (Some(3.0), Some(2.0)),
            "weapons stand before shields"
        );
        assert_eq!(num("systemlist/[0001]/piplist/[0001]/pipamount"), Some(1.0));
    }

    #[test]
    fn the_aspect_of_a_quad_follows_its_texture_axes() {
        // 4 m wide, 3 m high, mapped on the top left quarter of the texture
        let tri = (
            [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 0.0, -3.0]],
            [[0.0, 0.0], [0.5, 0.0], [0.0, 0.5]],
        );
        assert!((quad_aspect([tri].into_iter(), [0.5, 0.5]).unwrap() - 4.0 / 3.0).abs() < 1e-9);
        assert_eq!(
            quad_aspect([(tri.0, [[0.0, 0.0]; 3])].into_iter(), [1.0, 1.0]),
            None
        );
    }

    #[test]
    fn a_readout_goes_into_a_key_and_back() {
        let r = Readout {
            class: Some("AEGS_X".into()),
            pips: vec![("engines".into(), 4)],
            hull: Some(50),
            shields: vec![Some(6169), None],
            parts: vec![("COOL_X_S01".into(), Some(100)), ("RADR_Y".into(), None)],
            tanks: vec![("HTNK_X".into(), Some(130)), ("QTNK_X".into(), None)],
        };
        let k = format!("{}{}", key("DRAK", "Shields", 1.0), r.suffix());
        assert_eq!(parse_key(&k), Some(("DRAK", "Shields", 100)));
        assert_eq!(
            k,
            "mfd.DRAK.Shields.100~cAEGS_X~wengines:4~h50~s6169,x~pCOOL_X_S01:100,RADR_Y:x~tHTNK_X:130,QTNK_X:x"
        );
        assert_eq!(
            Readout::parse(k.split_once(VALUES_MARK).unwrap().1),
            Some(r)
        );
        assert_eq!(Readout::default().suffix(), "");
        for bad in ["", "q1", "h", "s1,b", "pa b:1", "pA"] {
            assert_eq!(Readout::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_fuel_gauge_needs_every_tank_of_its_kind() {
        let tank = |kind: &str, room: f64| Some((kind.to_string(), room));
        let full = [
            (tank("FuelTank", 130.0), Some(65)),
            (tank("ExternalFuelTank", 70.0), Some(70)),
            (tank("QuantumFuelTank", 460.0), None),
        ];
        assert_eq!(gauge_shares(&full), [Some(0.675), None]);
        assert_eq!(gauge_shares(&[]), [None, None]);
        assert_eq!(
            gauge_shares(&[(tank("FuelTank", 1.0), Some(1)), (None, Some(1))]),
            [None, None]
        );
    }

    #[test]
    fn keys_round_trip_and_refuse_anything_else() {
        let k = key("DRAK", "SelfStatus", 4.0 / 3.0);
        assert_eq!(parse_key(&k), Some(("DRAK", "SelfStatus", 133)));
        assert_eq!(
            parse_key(&key("", "Shields", 100.0)),
            Some(("", "Shields", 600))
        );
        for bad in [
            "mfd.DRAK.Shields",
            "mfd.drak.Shields.100",
            "mfd.DRAK.../.100",
            "mfd.DRAK.Shields.100.x",
            "mfd.DRAK.Shields.7",
            "SomeClass",
        ] {
            assert_eq!(parse_key(bad), None, "{bad}");
        }
    }

    #[test]
    fn page_arrows_take_the_makers_picture() {
        let mut widgets = [
            json!({"name": "icon_Previous", "image": "a/arrow_carat_left.svg"}),
            json!({"name": "shape_Next", "image": "a/arrow_carat_right.svg"}),
        ];
        maker_arrows(&mut widgets, "maker.svg");
        assert_eq!(widgets[0]["image"], "maker.svg");
        assert_eq!(widgets[0]["flip"], json!([true, true]));
        assert_eq!(widgets[1]["image"], "a/arrow_carat_right.svg");
    }

    #[test]
    fn the_battery_block_stacks_downwards_with_its_offline_word_alone() {
        let widget = |name: &str, parent: i64| json!({"name": name, "parent": parent, "active": true, "label": {}});
        let mut widgets = vec![
            widget(BATTERY_AROUND, -1),
            widget(BATTERY_BOX, 0),
            widget(BATTERY_WORDS, 1),
            widget("", 2),
            widget(BATTERY_WORD, 2),
            widget("", -1),
        ];
        widgets[1]["flex"] = json!({"dir": "ColumnReverse"});
        widgets[2].as_object_mut().unwrap().remove("label");
        order_battery(&mut widgets);
        assert_eq!(widgets[1]["flex"]["dir"], COLUMN_DOWN);
        let shown: Vec<bool> = widgets.iter().map(|w| w["active"] == true).collect();
        assert_eq!(shown, [true, true, true, false, true, true]);
    }
}

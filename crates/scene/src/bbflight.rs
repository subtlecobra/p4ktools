//! The picture of a pilot's flight display as data: the game's advanced ship HUD (`H_HUD_Vehicle_Ports` and the
//! `ADV_HUD_*` canvases it places), composed by the canvas's own bindings in the colours of the ship maker's displays.  A
//! display is named by a key `flight.<MAKER>.<mode>` (the mode `1` navigation, `2` combat, `0` not known).
//!
//! What changes while flying is left to the caller: the texts it writes are bound (`bind.label`) to a slot's name, and the
//! boxes it draws in (the two tapes' scales, the velocity and load crosses) carry a `slot`.  What no recording says (the flight assists, the throttle's and the
//! limiter's marks, how full the speed and afterburner tapes are, the operator mode) is left out.
//!
//! CONFIRMED on the records: the canvases, their boxes (a column of the modes, the velocity cross and the fuel beside the
//! speed tape; the afterburner tape, the altitude tape, then the countermeasures, the load cross and the height readouts)
//! and the variables their bindings read.  The layout box's proportion is that of its transform (200 wide, 0.77 of it
//! high) and its own 35 % height.
//!
//! MEASURED on a screenshot of the game, not read from the records: the muted colour of the titles and the strength of
//! the tapes' bands.

use crate::bbcanvas::TextOf;
use crate::bbflat::{both, doc_json, flatten, Ctx, Var};
use crate::bbhud::fonts_of;
use p4k_formats::dcb::Dcb;
use p4k_formats::swffont::Font;
use regex::Regex;
use serde_json::{json, Value as Json};
use std::collections::HashMap;
use std::sync::OnceLock;

/// The key of the pictures of the ship's radar: not a canvas to paint, but its art and font for a caller that draws the
/// radar (the game's is a hologram of textured meshes).
pub const RADAR_KEY: &str = "flight.radar";
/// The radar's disc, its sweep and the sheet of its heading numbers and contact mark, in the order of their widgets.
/// CONFIRMED: the textures of the `ui_r_*radarmapscreen_*` materials and of the ship's radial grid.
const RADAR_TEXTURES: [&str; 3] = [
    "ui/textures/ships/hud/radar_radial_grid_blur_1.tif",
    "ui/textures/r_radarmapscreen/3d_object_textures/r_radarmapscreen_idle_animation.tif",
    "ui/textures/r_radarmapscreen/3d_object_textures/r_radarmapscreen_coordinates_novalue.tif",
];
/// The start of the key of a flight display.
pub const KEY_PREFIX: &str = "flight.";
const LAYOUT: &str = "BuildingBlocks_Canvas.H_HUD_Vehicle_Ports";
/// The box of the layout the display is drawn from: what lies outside it is for other modes.
const ROOT: &str = "base_LayoutPolicy";
/// The layout box in canvas units: at this width the canvases' text sizes, borders and gaps fit their boxes as on screen.
const WIDTH: f64 = 2340.0;
/// The box's width over its height: its transform is 200 units wide and 0.77 of that high, of which it takes 35 %.
const ASPECT: f64 = 1.0 / (0.35 * 0.77);
/// What hangs under the box (the units and titles under the tapes), as a share of its height.
const BELOW: f64 = 0.14;
/// Modes of a flight display's key: not known, navigation and combat.
const MODES: [u8; 3] = [0, 1, 2];
/// The canvas behind the display is the view: nothing fills it.
const BACKDROP: &str = "Background";
/// The labels of the countermeasure launchers, in the order the game lists them.
const LAUNCHERS: [&str; 2] = ["DECOY", "NOISE"];
const LAUNCHER_LIST: &str = "weaponcontroller/countermeasures/launchers";
/// The variables that say the display is on, as the game's code gives them.
const ON: [&str; 7] = [
    "flightcontroller/altitude/altitudeplanetavailable",
    "flightcontroller/altitude/altituderadaravailable",
    "flightcontroller/altitude/altitudecombinedavailable",
    "flightcontroller/flightuiconfig/advancedhudenabled",
    "flightcontroller/flightuiconfig/advancedhudlabelsenabled",
    "flightcontroller/altitude/tape/enabled",
    "flightcontroller/compass/enabled",
];
/// The values the texts are bound to: given any, the records' own text styles come with the widgets; the caller writes over
/// the text.
const VALUES: [&str; 9] = [
    "flightcontroller.forwardvelocity",
    "flightcontroller.hydrogenfuelratio",
    "flightcontroller.quantumfuelratio",
    "flightcontroller/altitude/altituderadar",
    "flightcontroller/altitude/verticalspeedindicatorvalue",
    "flightcontroller/atmosphericdensity",
    "flightcontroller/afterburner/capacityratio",
    "flightcontroller/gmeter/currentgs",
    "flightcontroller/gmeter/maxendureds",
];
const POWER_STATE: &str = "seatdashboard/powerstate";
const MASTER_MODE: &str = "controllablemanager/mastermode";
/// The alpha of the muted colour the titles and frames are drawn in.
const MUTED_ALPHA: f64 = 0.45;
/// The bands of the two tapes and their alpha.  The records give a fifth, which the game's glow lifts to about this on
/// screen; MEASURED.
const TAPE_BANDS: &str = "base_BarPlayHeadBG";
const TAPE_BANDS_ALPHA: f64 = 0.6;
/// Widgets the display leaves out: they show what nothing records (the pointer of the throttle, the goal and limiter marks,
/// how full a tape is, the flight assists and the operator mode), or belong to alerts.
const LEFT_OUT: [&str; 16] = [
    "base_SymbolBounds",
    "base_Bar",
    "base_BarPlayHead",
    "base_TargetStalk",
    "base_LimiterStalk",
    "base_StallStalk",
    "base_CruiseBar",
    "base_ZeroIndicator",
    "base_FormationSymbol",
    "base_WarningSymbol",
    "base_ESP",
    "base_CPLD",
    "text_OM",
    "base_GSAF_Icon",
    "base_Alterts",
    "base_Dial",
];
/// A widget's slot and whether its text is muted.
type Slot = (&'static str, bool);
/// The text widgets the caller writes, or whose colour is that of a title, by the canvas and the widget's name: the slot
/// each takes, in the order the canvas draws the widgets of that name.
const TEXTS: [(&str, &str, &[Slot]); 20] = [
    ("Canvas_Vel", "text_Readout", &[("speed", false), ("speedUnit", true)]),
    ("Canvas_Aft", "text_Readout", &[("afterburner", false), ("afterburnerName", false)]),
    ("Canvas_Modes", "test_MM", &[("mode", true)]),
    ("Canvas_LeftReadouts", "text_H-FUEL_Value", &[("hydrogen", false)]),
    ("Canvas_LeftReadouts", "text_H-FUEL_Title", &[("hydrogenName", true)]),
    ("Canvas_LeftReadouts", "text_Q-FUEL_Value", &[("quantum", false)]),
    ("Canvas_LeftReadouts", "text_Q-FUEL_Title", &[("quantumName", true)]),
    ("Canvas_AltTape", "text_Readout", &[("altitudeUnit", false)]),
    ("Canvas_AltTape", "altitude_Value", &[("altitude", false)]),
    ("Canvas_CMS", "text_CMName", &[("decoyName", true), ("noiseName", true)]),
    ("Canvas_CMS", "text_CMAmmo", &[("decoy", false), ("noise", false)]),
    ("Canvas_GBall", "text_CurrentGs", &[("load", false)]),
    ("Canvas_GBall", "text_MaxGs", &[("maxLoad", true)]),
    ("Canvas_GBall", "text_Title", &[("loadUnit", true)]),
    // the records name the title of these rows their value and the value their title
    ("Canvas_RightReadouts", "text_R-ALT_Value", &[("radarAltitudeName", true)]),
    ("Canvas_RightReadouts", "text_R-ALT_Title", &[("radarAltitude", false)]),
    ("Canvas_RightReadouts", "text_VSI_Value", &[("climbName", true)]),
    ("Canvas_RightReadouts", "text_VSI_Title", &[("climb", false)]),
    ("Canvas_RightReadouts", "text_ATMO_Value", &[("airName", true)]),
    ("Canvas_RightReadouts", "text_ATMO_Title", &[("air", false)]),
];
/// The boxes the caller draws in, by their canvas and widget: the compass, the two tapes' scales and the two crosses.
const BOXES: [(&str, &str, &str); 5] = [
    ("Canvas_Compass", "base_Current", "compass"),
    ("Canvas_AltTape", "altitude_Box", "altitudeBox"),
    ("Canvas_VelBall", "base_Diagram", "velocityCross"),
    ("Canvas_GBall", "base_Diagram", "loadCross"),
    ("Canvas_Vel", "base_BarBounds", "speedTape"),
];
/// The compass's caret is the altitude tape's picture, which points right: the game shows it pointing up at the ticks
/// (MEASURED).
const CARET: (&str, &str) = ("Canvas_Compass", "base_Current");
const CARET_TURN_DEG: f64 = -90.0;
/// The heading under the compass's caret, the one text of that canvas outside its ticks.
const HEADING: (&str, &str, &str) = ("Canvas_Compass", "text_Label", "heading");
/// The size of a text the records give none, in canvas units: that of the other texts of the display.
const TEXT_SIZE: f64 = 36.0;
/// Letters and signs the caller's texts may hold, so that their glyphs come with the picture.
const CALLER_LETTERS: &str =
    "0123456789 .,-+%:/?!°'\"()_#&ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyzÁÉÍÓÚÑÜáéíóúñü";
const CANVAS_PREFIX: &str = "Canvas_";

/// The folder of the art of the flight display.
const ART_FOLDER: &str = "hud_generic";
/// A shape of that art names its palette colour as `colorstyle:<name>`, the opacity before it (`opacity:<percent>_`) or
/// none; a colon can be written `_x3A_`.
const ART_ID: &str = r#"id="(?:opacity(?::|_x3A_)(\d+)_)?colorstyle(?::|_x3A_)([A-Za-z0-9]+)[^"]*""#;
const WHOLE: &str = "100";

/// The maker and mode of a key.
fn parse_key(key: &str) -> Option<(&str, u8)> {
    let (maker, mode) = key.strip_prefix(KEY_PREFIX)?.split_once('.')?;
    let mode = mode.parse().ok().filter(|m| MODES.contains(m))?;
    let plain = !maker.is_empty() && maker.chars().all(|c| c.is_ascii_alphanumeric());
    plain.then_some((maker, mode))
}

/// The key of the flight display of a ship class (whose name starts with its maker) in a mode.
pub fn key(ship_class: &str, mode: Option<u8>) -> String {
    let maker = ship_class.split('_').next().unwrap_or_default();
    let mode = mode.filter(|m| MODES.contains(m)).unwrap_or(0);
    format!("{KEY_PREFIX}{maker}.{mode}")
}

/// Whether the picture at `path` is art of the flight display, which [`tint_art`] colours.
pub fn is_art(path: &str) -> bool {
    path.to_ascii_lowercase().contains(ART_FOLDER)
}

/// A vector picture of the flight display in the colours it is shown in: each shape in the palette colour its id names.
/// `colour` gives a palette name's colour (red, green, blue 0 to 255, alpha).
pub fn tint_art(svg: &str, colour: impl Fn(&str) -> Option<[f64; 4]>) -> String {
    static ID: OnceLock<Regex> = OnceLock::new();
    let id = ID.get_or_init(|| Regex::new(ART_ID).unwrap());
    // written the way the recolouring of the other displays reads it
    let plain = id.replace_all(svg, |m: &regex::Captures| {
        let percent = m.get(1).map_or(WHOLE, |p| p.as_str());
        format!(r#"id="colorstyle:{}_opacity:{percent}""#, &m[2])
    });
    crate::bbcanvas::recolour_svg(&plain, colour).unwrap_or_else(|| plain.into_owned())
}

/// The variables the canvases' bindings read.
fn variables(mode: u8) -> HashMap<String, Var> {
    let mut vars: HashMap<String, Var> = ON
        .iter()
        .map(|name| (name.to_string(), Var::Bool(true)))
        .collect();
    vars.extend(VALUES.iter().map(|name| (name.to_string(), Var::Num(1.0))));
    vars.insert(POWER_STATE.into(), Var::Num(1.0));
    vars.insert(MASTER_MODE.into(), Var::Num(f64::from(mode)));
    vars.insert(LAUNCHER_LIST.into(), Var::Num(LAUNCHERS.len() as f64));
    for (i, name) in LAUNCHERS.iter().enumerate() {
        let row = format!("{LAUNCHER_LIST}/[{i:04}]/");
        vars.insert(format!("{row}launchername"), Var::Lit(both(name, name)));
    }
    vars
}

/// The canvas widget a widget is drawn inside of.
fn canvas_of(widgets: &[Json], mut at: usize) -> Option<&str> {
    loop {
        let w = widgets.get(at)?;
        if let Some(name) = w["name"].as_str().filter(|n| n.starts_with(CANVAS_PREFIX)) {
            return Some(name);
        }
        at = usize::try_from(w["parent"].as_i64()?).ok()?;
    }
}

/// Only the box named `ROOT` and what is in it, the box filling a picture of `size`; `None` when the layout has none.
fn rooted(widgets: Vec<Json>, size: [f64; 2]) -> Option<Vec<Json>> {
    let root = widgets.iter().position(|w| w["name"] == ROOT)?;
    let mut place: HashMap<i64, usize> = HashMap::new();
    let mut out: Vec<Json> = vec![];
    for (i, mut w) in widgets.into_iter().enumerate().skip(root) {
        if i == root {
            let fixed = |v: f64| json!({"v": v, "m": "Fixed"});
            w["parent"] = json!(-1);
            (w["w"], w["h"]) = (fixed(size[0]), fixed(size[1]));
            (w["anchor"], w["pivot"], w["pos"]) = (json!([0.0, 0.0]), json!([0.0, 0.0]), json!([0.0, 0.0]));
        } else {
            let Some(&at) = place.get(&w["parent"].as_i64().unwrap_or(-1)) else {
                continue;
            };
            w["parent"] = json!(at);
        }
        place.insert(i as i64, out.len());
        out.push(w);
    }
    Some(out)
}

/// Gives the widgets their slots and colours, and hides those left out.
fn dress(widgets: &mut [Json], palette: &HashMap<&'static str, [f64; 4]>) {
    let muted = palette
        .get("Bright")
        .map(|&[r, g, b, _]| json!([r, g, b, MUTED_ALPHA]));
    let base = palette.get("Base").map(|c| json!(c));
    let found: Vec<Option<(String, String)>> = (0..widgets.len())
        .map(|i| {
            let name = widgets[i]["name"].as_str()?.to_string();
            Some((canvas_of(widgets, i)?.to_string(), name))
        })
        .collect();
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    for (w, found) in widgets.iter_mut().zip(found) {
        if LEFT_OUT.iter().any(|n| w["name"] == *n) {
            w["active"] = json!(false);
        }
        if w["name"] == TAPE_BANDS {
            w["alpha"] = json!(TAPE_BANDS_ALPHA);
        }
        let Some((canvas, name)) = found else { continue };
        if (canvas.as_str(), name.as_str()) == CARET {
            w["rot"] = json!(CARET_TURN_DEG);
        }
        let boxes = BOXES.iter().chain([&HEADING]);
        if let Some(&(c, _, slot)) = boxes.into_iter().find(|(c, n, _)| *c == canvas && *n == name) {
            // the heading is a text, the others are boxes the caller draws in
            if (c, name.as_str()) == (HEADING.0, HEADING.1) {
                w["bind"] = json!({"label": slot});
            } else {
                w["slot"] = json!(slot);
            }
        }
        let Some((_, _, slots)) = TEXTS.iter().find(|(c, n, _)| *c == canvas && *n == name) else {
            continue;
        };
        let nth = seen.entry((canvas, name)).or_insert(0);
        if let Some(&(slot, quiet)) = slots.get(*nth) {
            w["bind"] = json!({"label": slot});
            if let Some(c) = if quiet { muted.clone() } else { base.clone() } {
                w["color"] = c;
            }
        }
        *nth += 1;
    }
}

/// The radar's pictures and the font of its words, in the form of a canvas.
fn radar_json(fonts: &[Font]) -> Json {
    let mut widgets: Vec<Json> = RADAR_TEXTURES
        .iter()
        .map(|path| json!({ "image": path }))
        .collect();
    widgets.push(json!({"label": {"en": CALLER_LETTERS, "es": CALLER_LETTERS}}));
    let glyphs = fonts_of(&mut widgets, fonts);
    widgets.pop();
    json!({ "class": RADAR_KEY, "w": 1.0, "h": 1.0, "palette": {}, "widgets": widgets, "fonts": glyphs })
}

/// The picture of the display `key` as the JSON of `bbcanvas::canvas_json`, with the glyphs of `fonts`; `None` for a key
/// that is none or records without the layout.
pub fn flight_json(d: &Dcb, key: &str, loc: TextOf, fonts: &[Font]) -> Option<Json> {
    if key == RADAR_KEY {
        return Some(radar_json(fonts));
    }
    let (maker, mode) = parse_key(key)?;
    let (palette, brand) = crate::bbmfd::maker_palette(d, maker);
    let ctx = Ctx {
        d,
        loc,
        brand: brand.clone(),
        palette,
        vars: variables(mode),
        deep_styles: true,
        looks: true,
        aspect: 1.0,
        library_rows: true,
        inventory: false,
        svg_fills: true,
    };
    let layout = *d.find_records(LAYOUT, true).first()?;
    let size = [WIDTH, WIDTH / ASPECT];
    let mut widgets = rooted(flatten(&ctx, layout), size)?;
    dress(&mut widgets, &ctx.palette);
    // the fonts carry every letter the caller may write
    widgets.push(json!({"label": {"en": CALLER_LETTERS, "es": CALLER_LETTERS}}));
    let glyphs = fonts_of(&mut widgets, fonts);
    let font = widgets.pop()?["font"].clone();
    for w in &mut widgets {
        if !w["bind"].is_null() {
            if w["font"].is_null() {
                w["font"] = font.clone();
            }
            if w["size"].is_null() {
                w["size"] = json!(TEXT_SIZE);
            }
        }
    }
    let size = [size[0], size[1] * (1.0 + BELOW)];
    let mut doc = doc_json(&ctx, key, LAYOUT, &brand, size, widgets, BACKDROP);
    doc["fonts"] = json!(glyphs);
    // the display is seen through: no backdrop is filled
    doc["palette"].as_object_mut()?.remove(BACKDROP);
    Some(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_names_a_maker_and_a_mode() {
        assert_eq!(key("TEST_Ship_A", Some(2)), "flight.TEST.2");
        assert_eq!(key("TEST", Some(7)), "flight.TEST.0");
        assert_eq!(parse_key("flight.TEST.1"), Some(("TEST", 1)));
        for bad in ["flight.TEST", "flight..1", "flight.TEST.3", "flight.a/b.1", "hud.TEST.1"] {
            assert_eq!(parse_key(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_radar_names_its_pictures() {
        let doc = radar_json(&[]);
        assert_eq!(doc["widgets"].as_array().map(Vec::len), Some(RADAR_TEXTURES.len()));
        assert_eq!(doc["widgets"][0]["image"], RADAR_TEXTURES[0]);
    }

    #[test]
    fn a_shape_of_the_art_takes_the_palette_colour_its_id_names() {
        let colour = |name: &str| (name == "Critical").then_some([200.0, 1.0, 2.0, 1.0]);
        assert!(is_art("UI/Textures/Vector/HUD_GENERIC/test.svg"));
        for id in ["opacity:50_colorstyle:Critical", "colorstyle:Critical_00000012345_", "opacity_x3A_50_colorstyle_x3A_Critical"] {
            let tinted = tint_art(&format!(r##"<path id="{id}" fill="#FFFFFF"/>"##), colour);
            assert!(tinted.contains(r#"fill="rgb(200,1,2)""#), "{tinted}");
        }
        let half = tint_art(r##"<path id="opacity:50_colorstyle:Critical" fill="#FFFFFF"/>"##, colour);
        assert!(half.contains(r#"fill-opacity="0.5""#), "{half}");
    }

    #[test]
    fn the_picture_is_the_layout_box_with_slots_and_without_what_nothing_records() {
        let widget = |name: &str, parent: i64| json!({"name": name, "parent": parent, "active": true});
        let all = vec![
            widget("other", -1),
            widget(ROOT, 0),
            widget("Canvas_Vel", 1),
            widget("text_Readout", 2),
            widget("text_Readout", 2),
            widget("base_Bar", 2),
            widget("sibling", 0),
        ];
        let mut out = rooted(all, [10.0, 5.0]).unwrap_or_default();
        assert_eq!(out.len(), 5);
        assert_eq!((&out[0]["parent"], &out[1]["parent"]), (&json!(-1), &json!(0)));
        dress(&mut out, &HashMap::from([("Base", [1.0; 4]), ("Bright", [2.0; 4])]));
        assert_eq!((&out[2]["bind"]["label"], &out[3]["bind"]["label"]), (&json!("speed"), &json!("speedUnit")));
        assert_eq!(out[2]["color"], json!([1.0, 1.0, 1.0, 1.0]));
        assert_eq!(out[3]["color"], json!([2.0, 2.0, 2.0, MUTED_ALPHA]));
        assert_eq!(out[4]["active"], false);
    }
}

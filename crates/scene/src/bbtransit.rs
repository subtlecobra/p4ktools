//! A lift's floor panel as it reads at one moment: the class's own screen canvas with the values the game fills in while it
//! runs, flattened by `bbflat`.
//!
//! What the data says (CONFIRMED on the records of `I_Trn_Elevator_Interior`): the canvas reads
//! `transitDisplay.destinations` and `transitDisplay.importantdestinations` (its two lists, each row with `name` and
//! `stoprequested`), `transitdisplay.currentStopName` / `nextStopName`, `transitDisplay.traveldirection` (0 shows "Current
//! floor", anything else "Next floor"; 1 and 255 light its arrows) and `transitDisplay.canDoorOpen` (the doors button).
//!
//! The rows, the header pair and the doors button are components of the game's style kits, which the canvas only names.
//! Their look is read from the brand's list style (`SK_<brand>_ListItemStyles`): the fill of a row and of the lit one, the
//! side rails, the chevron's picture and turn, and the colour of the lit row's text.
//!
//! What is INFERRED here: that a list's variable is read as its number of rows, which of 1 and 255 is up, and where the
//! chevron and the name stand in a row.

use crate::bbcanvas::{self, colour_of, Rgba, TextOf};
use crate::bbflat::{doc_json, flatten, palette, preset_icon, Ctx, Var};
use crate::bbhud::fonts_of;
use p4k_formats::dcb::{Dcb, Value};
use p4k_formats::swffont::Font;
use serde_json::{json, Value as Json};
use std::collections::HashMap;

/// The list styles of a brand, newest first, and the kit's own when the brand has none (`{}` is the brand without its
/// `S_`).
const LIST_STYLES: [&str; 3] = [
    "BuildingBlocks_Style.SK_{}_2_ListItemStyles",
    "BuildingBlocks_Style.SK_{}_ListItemStyles",
    "BuildingBlocks_Style.ModularKit_Default_ListItemStyles",
];
/// The kind a viewer writes text for.
const TEXT_KIND: &str = "WidgetTextField";
const BRAND_PREFIX: &str = "S_";
const BRAND_SLOT: &str = "{}";
/// How deep a style record is read.
const STYLE_DEPTH: usize = 8;
const LIST_ITEM_KIND: &str = "ComponentGeneralListItem";
const PAIR_KIND: &str = "ComponentLabelCaptionPair";
const HEADER_NAME: &str = "CurrentFloor";
const BUTTON_NAME: &str = "Button_OpenDoor";
const CURRENT_KEY: &str = "@elevator_currentfloor";
const NEXT_KEY: &str = "@elevator_nextfloor";
const DOORS_KEY: &str = "@ui_label_doors";
const ROW_STYLE: &str = "Heading4";
const HEADER_LABEL_STYLE: &str = "Heading6";
const HEADER_STYLE: &str = "Heading2";
/// The palette colours the look uses.
const BASE: &str = "Base";
const BACKGROUND: &str = "Background";
const SELECTED: &str = "Selected";
const DISABLED: &str = "Disabled";
/// The width of a row's side rails, in canvas units, and the fill of a row, when the style gives none.
const RAIL: f64 = 2.0;
const ROW_FILL_ALPHA: f64 = 0.5;
/// The chevron's size, when the style gives none, and where it and the name stand, as shares of the row's width.
const CHEVRON: f64 = 32.0;
const CHEVRON_AT: f64 = 0.04;
const NAME_AT: f64 = 0.14;
const NAME_WIDE: f64 = 0.84;
/// The size of a row's name, in canvas units.
const ROW_PX: f64 = 40.0;
/// The header: the size of its two lines and how far each stands from the middle of the pair, and the doors button's height.
const HEADER_LABEL_PX: f64 = 26.0;
const HEADER_PX: f64 = 46.0;
const HEADER_LINE: f64 = 22.0;
/// How far above the middle of its box the header pair stands, so that it clears the rule under it.
const HEADER_UP: f64 = 62.0;
/// The height of a row: five of them and their gaps fit the list, as on the game's panel.
const ROW_HIGH: f64 = 80.0;
const BUTTON_HIGH: f64 = 56.0;
const SEPARATOR_KIND: &str = "WidgetSeparator";
const BRIGHT: &str = "Bright";
const ACCENT: &str = "Accent1";
/// How strong the dimmed doors button is drawn.
const DIMMED_ALPHA: f64 = 0.6;

/// What the class of every lift's panel starts with.
pub const PANEL_PREFIX: &str = "TransitInteractionUIPanel";
/// The floor's name while none is known.
const NO_NAME: &str = " ";
/// What the name of the canvas of the panel inside a car holds.
const CAR_CANVAS: &str = "Elevator_Interior";
/// The start of the key of a panel's picture reading what the lift reads.
pub const KEY_PREFIX: &str = "transit.";
/// Parts the class of the panel from what it reads.
const VALUES_MARK: char = '!';
/// Parts the values: the direction and the lit row, the floor of the header, the rows of the list, the rows set apart.
const PART_MARK: char = ';';
/// Parts the names of a list.
const NAME_MARK: char = ',';
/// In place of the lit row when none is.
const NONE_MARK: &str = "-";
/// The travel direction of a car that stands.
pub const STANDING: u8 = 0;
/// The travel directions the canvas knows for a moving car.
pub const UP: u8 = 1;
pub const DOWN: u8 = 255;
/// The most names one list of a key holds: more than any lift of the game has.
const MAX_ROWS: usize = 64;

/// What a floor panel reads at a moment. Names are localisation keys of the lift's stops.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    /// [`STANDING`], [`UP`] or [`DOWN`].
    pub direction: u8,
    /// The floor of the header: where the car stands, or where it goes.
    pub here: String,
    pub floors: Vec<String>,
    /// The floors the game sets apart (the way out of a station).
    pub important: Vec<String>,
    /// The lit row, counted over `floors` and then `important`.
    pub selected: Option<usize>,
}

/// A name a key can carry: a stop's name has none of the marks.
fn carried(name: &str) -> String {
    name.replace([VALUES_MARK, PART_MARK, NAME_MARK], " ")
}

/// What `reading` adds to a panel's key.
pub fn values(reading: &Reading) -> String {
    let list = |names: &[String]| {
        names
            .iter()
            .map(|n| carried(n))
            .collect::<Vec<_>>()
            .join(&NAME_MARK.to_string())
    };
    let selected = reading
        .selected
        .map_or_else(|| NONE_MARK.to_owned(), |n| n.to_string());
    let parts = [
        format!("{}{NAME_MARK}{selected}", reading.direction),
        carried(&reading.here),
        list(&reading.floors),
        list(&reading.important),
    ];
    parts.join(&PART_MARK.to_string())
}

/// The key of the picture of the screen `class_key` (see `bbcanvas::screen_key`) reading `reading`.
pub fn key(class_key: &str, reading: &Reading) -> String {
    format!("{KEY_PREFIX}{class_key}{VALUES_MARK}{}", values(reading))
}

/// The class key and the reading a key names, `None` for any other text.
pub fn parse_key(key: &str) -> Option<(&str, Reading)> {
    let (class_key, values) = key.strip_prefix(KEY_PREFIX)?.split_once(VALUES_MARK)?;
    let mut parts = values.split(PART_MARK);
    let (direction, selected) = parts.next()?.split_once(NAME_MARK)?;
    let here = parts.next()?.to_owned();
    let list = |part: Option<&str>| -> Option<Vec<String>> {
        let names: Vec<String> = part?
            .split(NAME_MARK)
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .collect();
        (names.len() <= MAX_ROWS).then_some(names)
    };
    let reading = Reading {
        direction: direction.parse().ok()?,
        selected: match selected {
            NONE_MARK => None,
            n => Some(n.parse().ok()?),
        },
        here,
        floors: list(parts.next())?,
        important: list(parts.next())?,
    };
    Some((class_key, reading))
}

/// The variables of the canvas, by lower-case name.
fn variables(reading: &Reading) -> HashMap<String, Var> {
    let name = |n: &str| {
        if n.starts_with('@') {
            Var::Str(n.to_owned())
        } else {
            Var::Lit(n.to_owned())
        }
    };
    let moving = reading.direction != STANDING;
    let mut vars = HashMap::from([
        (
            "transitdisplay.traveldirection".to_owned(),
            Var::Num(f64::from(reading.direction)),
        ),
        ("transitdisplay.candooropen".to_owned(), Var::Bool(!moving)),
    ]);
    // the header is shown only with a current stop: with none known yet it gets a blank one
    let here = if reading.here.is_empty() {
        Var::Lit(NO_NAME.to_owned())
    } else {
        name(&reading.here)
    };
    if moving {
        vars.insert("transitdisplay.nextstopname".to_owned(), here.clone());
    }
    vars.insert("transitdisplay.currentstopname".to_owned(), here);
    let mut row = 0;
    for (list, names) in [
        ("transitdisplay.destinations", &reading.floors),
        ("transitdisplay.importantdestinations", &reading.important),
    ] {
        vars.insert(list.to_owned(), Var::Num(names.len() as f64));
        for (i, stop) in names.iter().enumerate() {
            let at = format!("{list}/[{i:04}]/");
            vars.insert(format!("{at}name"), name(stop));
            vars.insert(
                format!("{at}stoprequested"),
                Var::Bool(reading.selected == Some(row)),
            );
            row += 1;
        }
    }
    vars
}

/// What the brand's list style says of a row.
struct RowLook {
    fill: Rgba,
    lit: Rgba,
    rail: Rgba,
    text: Rgba,
    lit_text: Rgba,
    /// The size of the chevron.
    size: f64,
}

/// The last modifier of `field` in the entries named `entry`.
fn modifier<'a>(entries: &'a [Value], entry: &str, field: &str) -> Option<&'a Value> {
    entries
        .iter()
        .filter(|e| e.get("name").and_then(Value::as_str) == Some(entry))
        .filter_map(|e| e.get("modifiers").and_then(Value::as_list))
        .flatten()
        .rfind(|m| m.get("field").and_then(Value::as_str) == Some(field))
}

/// A colour of the palette at the opacity `alpha`.
fn shade(pal: &HashMap<&'static str, Rgba>, name: &str, alpha: f64) -> Rgba {
    let c = pal.get(name).copied().unwrap_or([0.0; 4]);
    [c[0], c[1], c[2], alpha]
}

fn row_look(d: &Dcb, brand: &str, pal: &HashMap<&'static str, Rgba>) -> RowLook {
    let brand = brand.strip_prefix(BRAND_PREFIX).unwrap_or(brand);
    let entries: Vec<Value> = LIST_STYLES
        .iter()
        .find_map(|name| {
            let found = d.find_records(&name.replace(BRAND_SLOT, brand), true);
            let rec = d.record(*found.first()?).ok()?;
            let data = d.record_data(&rec, STYLE_DEPTH).ok()?;
            Some(data.get("entries")?.as_list()?.to_vec())
        })
        .unwrap_or_default();
    let colour = |entry: &str, field: &str, name: &str, alpha: f64| {
        modifier(&entries, entry, field)
            .and_then(|m| colour_of(m.get("color")?, pal))
            .unwrap_or_else(|| shade(pal, name, alpha))
    };
    RowLook {
        fill: colour("Root", "BackgroundColor", DISABLED, ROW_FILL_ALPHA),
        lit: colour("RootSelected", "BackgroundColor", SELECTED, 1.0),
        rail: colour("Root", "BorderColorLeft", BASE, 1.0),
        text: colour("RootIconElementInstance", "FillColor", BASE, 1.0),
        lit_text: colour(
            "RootTextFieldInstancesSelected",
            "FillColor",
            BACKGROUND,
            1.0,
        ),
        size: modifier(&entries, "RootIcon", "SizeX")
            .and_then(|m| m.get("value")?.as_f64())
            .unwrap_or(CHEVRON),
    }
}

/// The picture of the icon each row template of the canvas asks for, by the template's name; a template that shows none is
/// left out.
fn row_icons(d: &Dcb, canvas: usize) -> HashMap<String, String> {
    let data = d
        .record(canvas)
        .ok()
        .and_then(|r| d.record_data(&r, 1).ok());
    let library = data.as_ref().and_then(|c| c.get("library")?.as_list());
    library
        .unwrap_or(&[])
        .iter()
        .filter_map(|w| {
            Some((
                w.get("name")?.as_str()?.to_owned(),
                preset_icon(w)?,
            ))
        })
        .collect()
}

/// The text of a stop's name or a key, as a canvas's label.
fn label(loc: TextOf, key: &str, style: &str) -> Json {
    let [en, es] = if key.starts_with('@') {
        loc(key).unwrap_or_default()
    } else {
        [key.to_owned(), key.to_owned()]
    };
    json!({"key": key, "en": en, "es": es, "style": style, "upper": true})
}

/// A widget that stands at `at` of its parent's width, half way down, `w` by `h`.
fn part(kind: &str, parent: usize, at: f64, w: Json, h: Json) -> Json {
    json!({"kind": kind, "name": "", "parent": parent, "active": true, "w": w, "h": h, "pad": [0, 0, 0, 0],
        "anchor": [at, 0.5], "pivot": [0.0, 0.5], "pos": [0, 0], "layer": 0, "alpha": 1.0, "inLayout": false,
        "grow": 0, "shrink": 0, "flex": null, "bg": null})
}

/// Draws the components the canvas only names: the rows, the header pair, the separators and the doors button.
fn dress(
    ctx: &Ctx,
    reading: &Reading,
    look: &RowLook,
    icons: &HashMap<String, String>,
    widgets: &mut Vec<Json>,
) {
    let fixed = |v: f64| json!({"v": v, "m": "Fixed"});
    let share = |v: f64| json!({"v": v, "m": "Percent"});
    let line = |parent: usize, at: f64, w: Json, h: Json, said: Json, ink: Rgba, px: f64| {
        let mut text = part(TEXT_KIND, parent, at, w, h);
        text["label"] = said;
        text["color"] = json!(ink);
        text["textAlign"] = json!("Left");
        text["size"] = json!(px);
        text
    };
    let mut names = reading.floors.iter().chain(&reading.important).enumerate();
    let moving = reading.direction != STANDING;
    for at in 0..widgets.len() {
        let name = widgets[at]["name"].as_str().unwrap_or_default().to_owned();
        match widgets[at]["kind"].as_str().unwrap_or_default() {
            LIST_ITEM_KIND => {
                let Some((row, stop)) = names.next() else {
                    continue;
                };
                let lit = reading.selected == Some(row);
                let ink = if lit { look.lit_text } else { look.text };
                widgets[at]["h"] = fixed(ROW_HIGH);
                widgets[at]["bg"] = json!(if lit { look.lit } else { look.fill });
                widgets[at]["border"] = rails(look.rail);
                if let Some(path) = icons.get(&name) {
                    let size = fixed(look.size);
                    let mut chevron =
                        part("WidgetCustomShape", at, CHEVRON_AT, size.clone(), size);
                    chevron["image"] = json!(path);
                    chevron["color"] = json!(ink);
                    chevron["contain"] = json!(true);
                    widgets.push(chevron);
                }
                let said = label(ctx.loc, stop, ROW_STYLE);
                widgets.push(line(at, NAME_AT, share(NAME_WIDE), share(1.0), said, ink, ROW_PX));
            }
            PAIR_KIND if name == HEADER_NAME => {
                let said = if moving { NEXT_KEY } else { CURRENT_KEY };
                // the pair's anchor is where its texts start, so the rest of the box is theirs
                let left = widgets[at]["anchor"][0].as_f64().unwrap_or(0.0);
                widgets[at]["w"] = share((1.0 - left).max(0.0));
                let bright = shade(&ctx.palette, BRIGHT, 1.0);
                let accent = shade(&ctx.palette, ACCENT, 1.0);
                for (up, said, ink, px) in [
                    (-HEADER_UP - HEADER_LINE, label(ctx.loc, said, HEADER_LABEL_STYLE), bright, HEADER_LABEL_PX),
                    (-HEADER_UP + HEADER_LINE, label(ctx.loc, &reading.here, HEADER_STYLE), accent, HEADER_PX),
                ] {
                    let mut text = line(at, 0.0, share(1.0), fixed(px), said, ink, px);
                    text["pos"] = json!([0.0, up]);
                    widgets.push(text);
                }
            }
            SEPARATOR_KIND => widgets[at]["rule"] = json!(true),
            _ if name == BUTTON_NAME => {
                let alpha = if moving { DIMMED_ALPHA } else { 1.0 };
                let ink = look.text;
                widgets[at]["kind"] = json!(TEXT_KIND);
                widgets[at]["h"] = fixed(BUTTON_HIGH);
                widgets[at]["label"] = label(ctx.loc, DOORS_KEY, HEADER_LABEL_STYLE);
                widgets[at]["color"] = json!(ink);
                widgets[at]["alpha"] = json!(alpha);
                widgets[at]["textAlign"] = json!("Center");
                widgets[at]["size"] = json!(HEADER_LABEL_PX);
                widgets[at]["border"] = rails([ink[0], ink[1], ink[2], alpha]);
            }
            _ => {}
        }
    }
}

/// A box's two side rails.
fn rails(colour: Rgba) -> Json {
    json!({"w": [0.0, RAIL, 0.0, RAIL], "r": [0.0, 0.0, 0.0, 0.0], "c": colour})
}

/// The picture of the panel `key` names: a `transit.` key with what the lift reads, or a panel's own class key, which shows
/// no floor. Both take the game's interface fonts.
pub fn transit_json(d: &Dcb, key: &str, loc: TextOf, fonts: &[Font]) -> Option<Json> {
    let plain = !key.starts_with(KEY_PREFIX);
    let (class_key, reading) = if plain {
        (key, Reading::default())
    } else {
        parse_key(key)?
    };
    let screen = bbcanvas::screen_of(d, class_key)?;
    // a call panel has no floor list to fill in
    if plain && !screen.canvas_name.contains(CAR_CANVAS) {
        let mut doc = bbcanvas::canvas_json(d, key, loc)?;
        let glyphs = fonts_of(doc["widgets"].as_array_mut()?, fonts);
        doc["fonts"] = json!(glyphs);
        return Some(doc);
    }
    let ctx = Ctx {
        d,
        loc,
        brand: screen.brand.clone(),
        palette: palette(d, &screen.style),
        vars: variables(&reading),
        deep_styles: true,
        looks: true,
        aspect: screen.size[0] / screen.size[1],
        library_rows: true,
        inventory: false,
        svg_fills: false,
    };
    let mut widgets = flatten(&ctx, screen.canvas);
    let look = row_look(d, &screen.brand, &ctx.palette);
    let icons = row_icons(d, screen.canvas);
    dress(&ctx, &reading, &look, &icons, &mut widgets);
    let glyphs = fonts_of(&mut widgets, fonts);
    let mut doc = doc_json(
        &ctx,
        key,
        &screen.canvas_name,
        &screen.brand,
        screen.size,
        widgets,
        "",
    );
    doc["brandInferred"] = json!(screen.brand_inferred);
    doc["fonts"] = json!(glyphs);
    Some(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading() -> Reading {
        Reading {
            direction: UP,
            here: "@cargo".into(),
            floors: vec!["@cargo".into(), "Hangar".into()],
            important: vec!["@entry".into()],
            selected: Some(0),
        }
    }

    #[test]
    fn a_key_gives_back_what_it_was_made_of() {
        let key = key("SomePanel@0000-1111", &reading());
        assert_eq!(
            key,
            "transit.SomePanel@0000-1111!1,0;@cargo;@cargo,Hangar;@entry"
        );
        assert_eq!(parse_key(&key), Some(("SomePanel@0000-1111", reading())));
        assert_eq!(parse_key("mfd.anything"), None);
        assert_eq!(parse_key("transit.SomePanel!x,-;a;b;c"), None);
    }

    #[test]
    fn rows_are_lit_over_both_lists() {
        let mut r = reading();
        r.selected = Some(2);
        let vars = variables(&r);
        let lit = |name: &str| vars.get(name).cloned();
        assert_eq!(
            lit("transitdisplay.destinations/[0000]/stoprequested"),
            Some(Var::Bool(false))
        );
        assert_eq!(
            lit("transitdisplay.importantdestinations/[0000]/stoprequested"),
            Some(Var::Bool(true))
        );
        assert_eq!(lit("transitdisplay.destinations"), Some(Var::Num(2.0)));
        assert_eq!(lit("transitdisplay.candooropen"), Some(Var::Bool(false)));
    }
}

//! The game's chat window as data: its own canvas (`HC_HUD_Chat_A`) with the messages given as the elements of its message
//! list, for a viewer to paint.
//!
//! CONFIRMED on the records: the canvas, the variables its bindings read (`/playerchat/...`, and under each message of the
//! list its sender, text and channel) and the row the list copies. INFERRED: the brand style of the palette (the visor's), the
//! size the window is drawn at (the width of the head-up display's chat widget), and that a channel's colour is the palette's
//! own, since the game gives it from code.
//!
//! The texts given are written as they are: nothing is kept here.

use crate::bbcanvas::{TextOf, PALETTE_ORDER};
use crate::bbflat::{both, flatten, palette, Ctx, Var};
use crate::bbhud::fonts_of;
use p4k_formats::dcb::Dcb;
use p4k_formats::swffont::Font;
use serde_json::{json, Map, Value as Json};
use std::collections::HashMap;

const CANVAS: &str = "BuildingBlocks_Canvas.HC_HUD_Chat_A";
const STYLE: &str = "BuildingBlocks_Style.SC_VISOR";
const BRANDS: &str = "SC_VISOR,S_VISR_A";
/// The width the window is drawn at, in canvas units: that of the head-up display's chat widget.
const WIDTH: f64 = 480.0;
/// What the window holds above and below the messages: the tabs (40), the input bar (30), the two gaps (8) and the
/// padding (16 and 20), as the records size them.
const AROUND_CONTENT: f64 = 122.0;
/// The bar of tabs, which the canvas draws above the messages.
const NAVBAR_WIDGET: &str = "top_navbar";
/// The palette colour a channel is written in.
const CHANNEL_COLOUR: &str = "Accent1";
const ROOT: &str = "playerchat";
/// The text widget of a row that holds a whole message: it runs over as many lines as it needs.
const MESSAGE_WIDGET: &str = "MessageV2";

/// The canvas holds the window twice: an older layout of the visor and the one drawn here.
const WINDOW_ROOT: &str = "canvas_root";
/// The box of the messages, and the height it is given here: taller than the game's 200, to show more of the log at once.
const CONTENT_WIDGET: &str = "chat_content";
const CONTENT_HEIGHT: f64 = 500.0;
/// The boxes around everything, sized by their content in the records: given the whole height, as the viewer measures a
/// row that wraps as only its tallest child.
const OUTER_WIDGETS: [&str; 2] = [WINDOW_ROOT, "padding"];

/// The widgets in a new order, given as their old places, with their parents numbered to match.
fn reordered(widgets: Vec<Json>, order: &[usize]) -> Vec<Json> {
    let mut at = vec![0; widgets.len()];
    for (new, &old) in order.iter().enumerate() {
        at[old] = new;
    }
    let mut kept: Vec<Option<Json>> = widgets.into_iter().map(Some).collect();
    order
        .iter()
        .filter_map(|&old| {
            let mut w = kept[old].take()?;
            if let Some(&parent) = w["parent"].as_u64().and_then(|p| at.get(p as usize)) {
                w["parent"] = json!(parent);
            }
            Some(w)
        })
        .collect()
}

/// For each widget (parents before their children), whether it or one around it is `marked`.
fn under(widgets: &[Json], marked: impl Fn(&Json) -> bool) -> Vec<bool> {
    let mut out: Vec<bool> = Vec::with_capacity(widgets.len());
    for (i, w) in widgets.iter().enumerate() {
        let above = w["parent"]
            .as_u64()
            .map(|p| p as usize)
            .filter(|&p| p < i)
            .is_some_and(|p| out[p]);
        out.push(above || marked(w));
    }
    out
}

/// The bar of tabs before what is beside it: the list is in painting order (by layer), which the viewer also lays out by,
/// and the bar's layer is above that of the messages it stands on top of.
fn navbar_first(widgets: Vec<Json>) -> Vec<Json> {
    let in_bar = under(&widgets, |w| w["name"] == NAVBAR_WIDGET);
    let Some(bar) = widgets.iter().position(|w| w["name"] == NAVBAR_WIDGET) else {
        return widgets;
    };
    let Some(parent) = widgets[bar]["parent"]
        .as_u64()
        .map(|p| p as usize)
        .filter(|&p| p < bar)
    else {
        return widgets;
    };
    let order: Vec<usize> = (0..=parent)
        .chain((0..widgets.len()).filter(|&i| in_bar[i]))
        .chain((parent + 1..widgets.len()).filter(|&i| !in_bar[i]))
        .collect();
    reordered(widgets, &order)
}

/// The widgets with those inside a list moved to the end, so that the places of all others do not depend on how many
/// messages there are.
fn rows_last(widgets: Vec<Json>) -> Vec<Json> {
    let in_list = under(&widgets, |w| w["kind"] == LIST_KIND);
    let in_row: Vec<bool> = widgets
        .iter()
        .enumerate()
        .map(|(i, w)| in_list[i] && w["kind"] != LIST_KIND)
        .collect();
    let order: Vec<usize> = (0..widgets.len())
        .filter(|&i| !in_row[i])
        .chain((0..widgets.len()).filter(|&i| in_row[i]))
        .collect();
    reordered(widgets, &order)
}

/// The widgets of the window's root alone, with their parents numbered anew.
fn window_only(widgets: Vec<Json>) -> Vec<Json> {
    let mut at: Vec<Option<usize>> = Vec::with_capacity(widgets.len());
    let mut out: Vec<Json> = vec![];
    for mut w in widgets {
        let parent = w["parent"].as_i64().and_then(|p| usize::try_from(p).ok());
        let under = match parent {
            None => (w["name"] == WINDOW_ROOT).then_some(-1),
            Some(p) => at.get(p).copied().flatten().map(|n| n as i64),
        };
        at.push(under.map(|_| out.len()));
        if let Some(n) = under {
            w["parent"] = json!(n);
            out.push(w);
        }
    }
    out
}

/// The key of the window with no message: its pictures are those of every window, at the same places in the list.
pub const KEY: &str = "chat.window";
/// The text at the head of the window, which names the selected tab.
const HEADER_WIDGET: &str = "NavBarHeader";
const LIST_KIND: &str = "WidgetList";

/// A text in English and in Spanish.
pub type Said = [String; 2];

/// One message of the window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub channel: Said,
    pub sender: String,
    pub text: String,
}

/// What the window shows: the tabs with the selected one, and the messages, oldest first. The first tab is the one of all
/// channels: only there does a message name its channel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Window {
    pub tabs: Vec<Said>,
    pub selected: usize,
    pub lines: Vec<Line>,
}

fn variables(window: &Window, colour: [f64; 4]) -> HashMap<String, Var> {
    let mut vars = HashMap::new();
    let mut put = |name: String, value: Var| {
        vars.insert(name, value);
    };
    let lit = |s: &str| Var::Lit(both(s, s));
    let two = |s: &Said| Var::Lit(both(&s[0], &s[1]));
    let tint = |put: &mut dyn FnMut(String, Var), under: String| {
        for (channel, value) in ["red", "green", "blue"].iter().zip(colour) {
            put(format!("{under}chatlobbycolour/{channel}"), Var::Num(value));
        }
    };
    put(format!("{ROOT}/showchat"), Var::Bool(true));
    put(format!("{ROOT}/focuschat"), Var::Bool(true));
    put(
        format!("{ROOT}/chatfilternavigation/selectedindex"),
        Var::Num(window.selected as f64),
    );
    put(
        format!("{ROOT}/chatfilternavigation/filtertabs"),
        Var::Num(window.tabs.len() as f64),
    );
    for (i, tab) in window.tabs.iter().enumerate() {
        put(
            format!("{ROOT}/chatfilternavigation/filtertabs/[{i:04}]/name"),
            two(tab),
        );
    }
    if let Some(tab) = window.tabs.get(window.selected) {
        put(format!("{ROOT}/activechatlobby/chatlobbyname"), two(tab));
        tint(&mut put, format!("{ROOT}/activechatlobby/"));
    }
    put(
        format!("{ROOT}/filteredmessages"),
        Var::Num(window.lines.len() as f64),
    );
    for (i, line) in window.lines.iter().enumerate() {
        let ns = format!("{ROOT}/filteredmessages/[{i:04}]/");
        put(format!("{ns}sender"), lit(&line.sender));
        put(format!("{ns}message"), lit(&line.text));
        put(format!("{ns}chatlobby/chatlobbyname"), two(&line.channel));
        tint(&mut put, format!("{ns}chatlobby/"));
    }
    vars
}

/// The picture of the window as the JSON of `bbcanvas::canvas_json`, with the glyphs of `fonts` its texts need; `None` for
/// records without it.
pub fn chat_json(d: &Dcb, window: &Window, loc: TextOf, fonts: &[Font]) -> Option<Json> {
    let root = d.find_records(CANVAS, true).first().copied()?;
    let pal = palette(d, STYLE);
    let colour = pal
        .get(CHANNEL_COLOUR)
        .or_else(|| pal.get("Base"))
        .copied()
        .unwrap_or([255.0; 4]);
    let ctx = Ctx {
        d,
        loc,
        brand: BRANDS.to_string(),
        palette: pal,
        vars: variables(window, colour),
        deep_styles: true,
        looks: false,
        aspect: 1.0,
        library_rows: true,
        inventory: false,
        svg_fills: false,
    };
    let mut widgets = window_only(flatten(&ctx, root));
    for w in &mut widgets {
        if w["name"] == MESSAGE_WIDGET {
            w["wrap"] = json!(true);
        }
        if w["name"] == CONTENT_WIDGET {
            w["h"] = json!({"v": CONTENT_HEIGHT, "m": "Fixed"});
        }
        if OUTER_WIDGETS.iter().any(|&name| w["name"] == name) {
            w["h"] = json!({"v": AROUND_CONTENT + CONTENT_HEIGHT, "m": "Fixed"});
        }
    }
    if let Some(tab) = window.tabs.get(window.selected) {
        for w in widgets.iter_mut().filter(|w| w["name"] == HEADER_WIDGET) {
            w["label"] =
                json!({"key": "", "en": tab[0], "es": tab[1], "style": "", "upper": false});
        }
    }
    let mut widgets = rows_last(navbar_first(widgets));
    let glyphs = fonts_of(&mut widgets, fonts);
    let colours: Map<String, Json> = PALETTE_ORDER
        .iter()
        .filter_map(|n| ctx.palette.get(n).map(|c| (n.to_string(), json!(c))))
        .collect();
    Some(json!({
        "class": KEY,
        "canvas": CANVAS.rsplit('.').next().unwrap_or(""),
        "w": WIDTH,
        "h": AROUND_CONTENT + CONTENT_HEIGHT,
        "brandInferred": true,
        "palette": colours,
        "widgets": widgets,
        "fonts": glyphs,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn widget(name: &str, parent: i64, kind: &str) -> Json {
        json!({"name": name, "parent": parent, "kind": kind})
    }

    #[test]
    fn only_the_windows_root_is_kept_and_rows_come_last() {
        let all = vec![
            widget("Root", -1, "DisplayWidget"),
            widget("Old", 0, "DisplayWidget"),
            widget(WINDOW_ROOT, -1, "DisplayWidget"),
            widget("List", 2, LIST_KIND),
            widget("Row", 3, "DisplayWidget"),
            widget("Words", 4, "WidgetText"),
            widget("Bar", 2, "DisplayWidget"),
        ];
        let out = rows_last(window_only(all));
        let names: Vec<(&str, i64)> = out
            .iter()
            .map(|w| (w["name"].as_str().unwrap(), w["parent"].as_i64().unwrap()))
            .collect();
        assert_eq!(
            names,
            [
                (WINDOW_ROOT, -1),
                ("List", 0),
                ("Bar", 0),
                ("Row", 1),
                ("Words", 3)
            ]
        );
    }

    #[test]
    fn the_bar_of_tabs_comes_before_the_messages() {
        let all = vec![
            widget("Padding", -1, "DisplayWidget"),
            widget("Content", 0, "DisplayWidget"),
            widget("Text", 1, "WidgetText"),
            widget(NAVBAR_WIDGET, 0, "DisplayWidget"),
            widget("Tab", 3, "WidgetText"),
        ];
        let out = navbar_first(all);
        let names: Vec<(&str, i64)> = out
            .iter()
            .map(|w| (w["name"].as_str().unwrap(), w["parent"].as_i64().unwrap()))
            .collect();
        assert_eq!(
            names,
            [
                ("Padding", -1),
                (NAVBAR_WIDGET, 0),
                ("Tab", 1),
                ("Content", 0),
                ("Text", 3)
            ]
        );
    }

    #[test]
    fn each_message_is_an_element_of_the_list() {
        let window = Window {
            tabs: vec![["All".into(), "Todos".into()]],
            selected: 0,
            lines: vec![Line {
                sender: "Tester".into(),
                text: "hello".into(),
                ..Line::default()
            }],
        };
        let vars = variables(&window, [1.0, 2.0, 3.0, 1.0]);
        assert_eq!(
            vars.get("playerchat/filteredmessages"),
            Some(&Var::Num(1.0))
        );
        assert_eq!(
            vars.get("playerchat/filteredmessages/[0000]/sender"),
            Some(&Var::Lit(both("Tester", "Tester")))
        );
        assert_eq!(
            vars.get("playerchat/activechatlobby/chatlobbyname"),
            Some(&Var::Lit(both("All", "Todos")))
        );
    }
}

//! The picture of a cockpit display (MFD) as data: the game's own display canvas (`M_Eng_MFDContent`, which holds the header and the
//! page) showing one view (`SMFDView`) in the style of a ship maker, with the values nobody gives at their defaults.
//!
//! A screen is named by a key `mfd.<maker>.<view>.<aspect>`: the maker code of the seat's dashboard, the view of the records
//! (`SelfStatus`) and the screen's width over height in hundredths.  The page of each screen comes from the dashboard's
//! `SMFDModeConfig` (`mfd::screen_defaults`).

use crate::bbcanvas::{TextOf, PALETTE_ORDER};
use crate::bbflat::{flatten, palette, Ctx, Var};
use p4k_formats::dcb::{Dcb, Value};
use serde_json::{json, Map, Value as Json};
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

/// The parts of a display key: maker, view and aspect in hundredths.
pub fn parse_key(key: &str) -> Option<(&str, &str, u32)> {
    let mut it = key.strip_prefix(KEY_PREFIX)?.split('.');
    let (maker, view, aspect) = (it.next()?, it.next()?, it.next()?.parse().ok()?);
    let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric());
    (it.next().is_none() && maker.chars().all(|c| c.is_ascii_uppercase()) && word(view) && ASPECTS.contains(&aspect)).then_some((maker, view, aspect))
}

/// The key of a display's picture (see the module doc).
pub fn key(maker: &str, view: &str, aspect: f64) -> String {
    let hundredths = ((aspect * 100.0).round() as u32).clamp(*ASPECTS.start(), *ASPECTS.end());
    let maker: String = maker.chars().filter(char::is_ascii_uppercase).collect();
    format!("{KEY_PREFIX}{maker}.{view}.{hundredths}")
}

/// Width over height of a screen as it lies in the model, measured along the texture axes of its first triangle with an area in both;
/// `None` when there is none. `span` is the size of the screen's rectangle in texture coordinates.
pub fn quad_aspect(triangles: impl Iterator<Item = ([[f64; 3]; 3], [[f64; 2]; 3])>, span: [f64; 2]) -> Option<f64> {
    for (p, t) in triangles {
        let (du1, dv1, du2, dv2) = (t[1][0] - t[0][0], t[1][1] - t[0][1], t[2][0] - t[0][0], t[2][1] - t[0][1]);
        let det = du1 * dv2 - du2 * dv1;
        if det.abs() < 1e-9 {
            continue;
        }
        let axis = |a: f64, b: f64| (0..3).map(|k| (a * (p[1][k] - p[0][k]) + b * (p[2][k] - p[0][k])) / det).map(|x| x * x).sum::<f64>().sqrt();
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
    found.sort_by_key(|&r| d.record_name(r).map(|n| (n.contains(TURRET_VIEW), n.into_owned())).unwrap_or_default());
    found.into_iter().find_map(|r| {
        let data = d.record(r).ok().and_then(|rec| d.record_data(&rec, 2).ok())?;
        if data.get("viewType").and_then(Value::as_str) != Some(wanted.as_str()) {
            return None;
        }
        let name = data.get("name").and_then(Value::as_str)?.to_string();
        let canvas = match data.get("landscapeCanvas")? {
            Value::Ref(_, guid) => (0..d.n_rec).find(|&i| d.record_guid_bytes(i).is_ok_and(|b| p4k_formats::dcb::guid_str(b) == *guid))?,
            _ => return None,
        };
        Some((name, d.record_name(canvas).ok()?.into_owned()))
    })
}

/// The picture of the display `key` as the JSON of `bbcanvas::canvas_json`, `None` for a key or a view the records do not have.
pub fn mfd_json(d: &Dcb, key: &str, loc: TextOf) -> Option<Json> {
    let (maker, view, aspect) = parse_key(key)?;
    let (name, canvas) = view_of(d, view)?;
    let content = d.find_records(CONTENT_CANVAS, true).first().copied()?;
    let own = format!("S_{maker}_HUD");
    let mut pal = palette(d, &format!("{STYLE_PREFIX}{own}"));
    let brand = if pal.is_empty() {
        pal = palette(d, &format!("{STYLE_PREFIX}{PLAIN_STYLE}"));
        PLAIN_STYLE.to_string()
    } else {
        own
    };
    let vars = HashMap::from([
        (VAR_CANVAS.to_string(), Var::Str(canvas)),
        (VAR_VIEW_NAME.to_string(), Var::Str(name)),
        (VAR_BACKGROUND.to_string(), Var::Bool(true)),
        (VAR_POWER.to_string(), Var::Num(POWERED)),
    ]);
    let ctx = Ctx { d, loc, brand: brand.clone(), palette: pal, vars, deep_styles: false };
    let widgets = flatten(&ctx, content);
    let colours: Map<String, Json> = PALETTE_ORDER.iter().filter_map(|n| ctx.palette.get(n).map(|c| (n.to_string(), json!(c)))).collect();
    Some(json!({
        "class": key,
        "canvas": CONTENT_CANVAS.rsplit('.').next().unwrap_or(""),
        "w": (HEIGHT * f64::from(aspect) / 100.0).round(),
        "h": HEIGHT,
        "brand": brand,
        "brandInferred": true,
        "palette": colours,
        "widgets": widgets,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_aspect_of_a_quad_follows_its_texture_axes() {
        // 4 m wide, 3 m high, mapped on the top left quarter of the texture
        let tri = ([[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 0.0, -3.0]], [[0.0, 0.0], [0.5, 0.0], [0.0, 0.5]]);
        assert!((quad_aspect([tri].into_iter(), [0.5, 0.5]).unwrap() - 4.0 / 3.0).abs() < 1e-9);
        assert_eq!(quad_aspect([(tri.0, [[0.0, 0.0]; 3])].into_iter(), [1.0, 1.0]), None);
    }

    #[test]
    fn keys_round_trip_and_refuse_anything_else() {
        let k = key("DRAK", "SelfStatus", 4.0 / 3.0);
        assert_eq!(parse_key(&k), Some(("DRAK", "SelfStatus", 133)));
        assert_eq!(parse_key(&key("", "Shields", 100.0)), Some(("", "Shields", 600)));
        for bad in ["mfd.DRAK.Shields", "mfd.drak.Shields.100", "mfd.DRAK.../.100", "mfd.DRAK.Shields.100.x", "mfd.DRAK.Shields.7", "SomeClass"] {
            assert_eq!(parse_key(bad), None, "{bad}");
        }
    }
}

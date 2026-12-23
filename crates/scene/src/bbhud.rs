//! The picture of the helmet's head-up display as data: the game's own visor canvas (`H_HUD_Visor_A`: the visor's frame and the
//! player status panel) in the visor's style, with the values of a person given and everything else left out.
//!
//! CONFIRMED on the records: the canvas, its nested canvases, the variables their bindings read (`stateattributes/[n]/...`, one
//! namespace per status widget), the statistic list `ActorStatType` and the thresholds of `ActorStatusComponent.PlayerStatusPU`.
//! INFERRED: which namespace index is which widget (by the widget canvases' order), that a status is shown in the game's alarm
//! colour while its value is inside the threshold range of a condition of the component, the injury levels from the wear
//! thresholds, and the range of the body temperature scale (the temperatures at which cold and heat start to hurt).
//!
//! A display is named by a key `hud.<health>.<temp>.<hunger>.<thirst>.<drug>.<wear>.<change>` (see [`Readout`]), so that it can be
//! asked for and kept like any other screen.  A value that is `x` was not given: its widget is not drawn.

use crate::bbcanvas::{TextOf, PALETTE_ORDER};
use crate::bbflat::{flatten, palette, Ctx, Var};
use p4k_formats::dcb::{Dcb, Value};
use p4k_formats::swffont::{Font, EM};
use serde_json::{json, Map, Value as Json};
use std::collections::HashMap;

/// The start of the key of a head-up display.
pub const KEY_PREFIX: &str = "hud.";
const ROOT_CANVAS: &str = "BuildingBlocks_Canvas.H_HUD_Visor_A";
/// The brand styles of the visor, later ones over earlier ones.
const BRANDS: &str = "SC_VISOR,S_VISR_A";
const PALETTE_STYLE: &str = "BuildingBlocks_Style.SC_VISOR";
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
const PARTS: [(&str, &str); 6] = [("head", "WearHead"), ("torso", "WearTorso"), ("leftarm", "WearLeftArm"), ("rightarm", "WearRightArm"), ("leftleg", "WearLeftLeg"), ("rightleg", "WearRightLeg")];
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
/// Body temperatures in the key are tenths of a degree.
const TENTHS: f64 = 10.0;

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
}

impl Readout {
    pub fn key(&self) -> String {
        let n = |v: Option<u16>| v.map_or(UNKNOWN.to_string(), |v| v.to_string());
        let temperature = self.temperature.map_or(UNKNOWN.to_string(), |t| format!("{}", (t * TENTHS).round() as i64));
        let wear = self.wear.map_or(UNKNOWN.to_string(), |w| w.map(|v| v.to_string()).join("-"));
        let change: String = self.change.iter().map(|&c| match c.signum() { 1 => 'u', -1 => 'd', _ => 'n' }).collect();
        format!("{KEY_PREFIX}{}.{temperature}.{}.{}.{}.{wear}.{change}", n(self.health), n(self.hunger), n(self.thirst), n(self.drug))
    }

    pub fn parse(key: &str) -> Option<Readout> {
        let parts: Vec<&str> = key.strip_prefix(KEY_PREFIX)?.split('.').collect();
        let [health, temperature, hunger, thirst, drug, wear, change] = parts[..] else { return None };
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
            let each: Vec<u16> = wear.split('-').map(|s| s.parse().ok()).collect::<Option<_>>()?;
            Some(each.try_into().ok()?)
        };
        let directions: Vec<i8> = change.chars().map(|c| match c { 'u' => Some(1), 'd' => Some(-1), 'n' => Some(0), _ => None }).collect::<Option<_>>()?;
        Some(Readout {
            health: value(health)?,
            temperature: value::<i16>(temperature)?.map(|t| f64::from(t) / TENTHS),
            hunger: value(hunger)?,
            thirst: value(thirst)?,
            drug: value(drug)?,
            wear,
            change: directions.try_into().ok()?,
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
            if let (Some(status), Some(trigger)) = (v.get("actorStatusType").and_then(Value::as_str), v.get("statusTrigger")) {
                if let (Some(min), Some(max)) = (trigger.get("triggerMinThreshold").and_then(Value::as_f64), trigger.get("triggerMaxThreshold").and_then(Value::as_f64)) {
                    out.push(Condition { stat: stat.to_string(), status: status.to_string(), min, max });
                }
            }
            o.fields.iter().for_each(|(_, f)| conditions_in(f, stat, out));
        }
        Value::List(l) => l.iter().for_each(|f| conditions_in(f, stat, out)),
        _ => {}
    }
}

fn conditions(d: &Dcb) -> Vec<Condition> {
    let mut out = vec![];
    if let Some(data) = d.find_records(STATUS_RECORD, true).first().and_then(|&r| d.record(r).ok()).and_then(|r| d.record_data(&r, STATUS_DEPTH).ok()) {
        conditions_in(&data, "", &mut out);
    }
    out
}

fn holds(all: &[Condition], stat: &str, status: &str, x: f64) -> bool {
    all.iter().any(|c| c.stat == stat && c.status == status && x >= c.min && x <= c.max)
}

fn threshold(all: &[Condition], stat: &str, status: &str) -> Option<(f64, f64)> {
    all.iter().find(|c| c.stat == stat && c.status == status).map(|c| (c.min, c.max))
}

/// The variables the canvases read for a readout.
fn variables(r: &Readout, all: &[Condition]) -> HashMap<String, Var> {
    let mut vars = HashMap::new();
    let mut set = |name: String, v: f64| vars.insert(name, Var::Num(v));
    for name in ["lensdisplay/isvisible", "lensdisplay/isvisoractive", "visor.isactive"] {
        set(name.to_string(), 1.0);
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
        let hurts = holds(all, "BodyTemperature", "Hypothermia", t) || holds(all, "BodyTemperature", "Hyperthermia", t);
        status(NS_TEMPERATURE, t, alarm(hurts), r.change[1]);
    }
    for (ns, v, stat, name, change) in [(NS_HUNGER, r.hunger, "Hunger", "Starved", r.change[2]), (NS_THIRST, r.thirst, "Thirst", "Dehydrated", r.change[3])] {
        if let Some(v) = v {
            status(ns, f64::from(v), alarm(holds(all, stat, name, f64::from(v))), change);
        }
    }
    if let Some(v) = r.drug.filter(|&v| v > 0) {
        let x = f64::from(v);
        let drunk = holds(all, "BloodDrugLevel", "Intoxicated", x) || holds(all, "BloodDrugLevel", "MildlyIntoxicated", x);
        let main = if holds(all, "BloodDrugLevel", "Overdosed", x) { MAIN_ALARM } else if drunk { MAIN_WARNING } else { MAIN_NORMAL };
        status(NS_DRUG, x, main, 0);
    }
    if let Some(health) = r.health {
        // the most the health ring can show
        set(format!("stateattributes/[{NS_HEALTH:04}]/statevalue4"), f64::from(health.max(100)));
        set(format!("stateattributes/[{NS_HEALTH:04}]/state2"), NOT_BLEEDING);
    }
    if let (Some((_, cold)), Some((hot, _))) = (threshold(all, "BodyTemperature", "Hypothermia"), threshold(all, "BodyTemperature", "Hyperthermia")) {
        set("static.minbodytemp".into(), cold);
        set("static.maxbodytemp".into(), hot);
    }
    if let Some(wear) = r.wear {
        set(format!("stateattributes/[{NS_DAMAGE:04}]/active"), 1.0);
        for ((part, stat), worn) in PARTS.iter().zip(wear) {
            let level = INJURIES.iter().enumerate().filter(|(_, s)| threshold(all, stat, s).is_some_and(|(min, _)| f64::from(worn) >= min)).map(|(i, _)| i + 1).max().unwrap_or(0);
            set(format!("stateattributes/[{NS_DAMAGE:04}]/injuryinfo/{part}/severity"), level as f64);
        }
    }
    vars
}

/// A font by the name a font record has (`BlenderPro-Medium`) among the fonts of the archive (`Blender Pro Medium`).
fn font_named<'a>(fonts: &'a [Font], name: &str) -> Option<&'a Font> {
    let plain = |s: &str| s.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    fonts.iter().find(|f| plain(&f.name) == plain(name))
}

/// The glyphs the texts of the widgets need, by font name, and each text widget told its font.
fn fonts_of(widgets: &mut [Json], fonts: &[Font]) -> Map<String, Json> {
    let mut used: HashMap<String, std::collections::BTreeSet<char>> = HashMap::new();
    for w in widgets.iter_mut() {
        let Some(label) = w.get("label") else { continue };
        let both: String = ["en", "es"].iter().filter_map(|l| label[*l].as_str()).collect();
        let chars: Vec<char> = both.chars().chain(both.to_uppercase().chars()).collect();
        let named = w["font"].as_str().filter(|n| !n.is_empty()).unwrap_or(DEFAULT_FONT).to_string();
        used.entry(named.clone()).or_default().extend(chars);
        used.entry(named.clone()).or_default().insert(' ');
        w["font"] = json!(named);
    }
    used.into_iter()
        .filter_map(|(name, chars)| {
            let font = font_named(fonts, &name)?;
            let glyphs: Map<String, Json> = font.glyphs.iter().filter(|g| chars.contains(&g.0)).map(|(c, a, p)| (c.to_string(), json!([a, p]))).collect();
            Some((name, json!({"em": EM, "ascent": font.ascent, "descent": font.descent, "glyphs": glyphs})))
        })
        .collect()
}

/// The picture of the display `key` as the JSON of `bbcanvas::canvas_json`, with the glyphs of `fonts` its texts need; `None` for a
/// key that is none or records without it.
pub fn hud_json(d: &Dcb, key: &str, loc: TextOf, fonts: &[Font]) -> Option<Json> {
    let readout = Readout::parse(key)?;
    let root = d.find_records(ROOT_CANVAS, true).first().copied()?;
    let pal = palette(d, PALETTE_STYLE);
    let ctx = Ctx { d, loc, brand: BRANDS.to_string(), palette: pal, vars: variables(&readout, &conditions(d)), deep_styles: true };
    let mut widgets = flatten(&ctx, root);
    let glyphs = fonts_of(&mut widgets, fonts);
    let colours: Map<String, Json> = PALETTE_ORDER.iter().filter(|n| **n != BACKDROP).filter_map(|n| ctx.palette.get(n).map(|c| (n.to_string(), json!(c)))).collect();
    Some(json!({
        "class": key,
        "canvas": ROOT_CANVAS.rsplit('.').next().unwrap_or(""),
        "w": CANVAS_SIZE[0],
        "h": CANVAS_SIZE[1],
        "brand": "SC_VISOR",
        "brandInferred": true,
        "palette": colours,
        "widgets": widgets,
        "fonts": glyphs,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_round_trips_and_keeps_what_was_not_given() {
        let r = Readout { health: Some(73), temperature: Some(36.5), hunger: None, thirst: Some(5), drug: Some(0), wear: Some([0, 14, 250, 0, 0, 0]), change: [-1, 0, 0, 1] };
        assert_eq!(r.key(), "hud.73.365.x.5.0.0-14-250-0-0-0.dnnu");
        assert_eq!(Readout::parse(&r.key()), Some(r));
        assert_eq!(Readout::parse(&Readout::default().key()), Some(Readout::default()));
        for bad in ["hud.", "mfd.DRAK.Shields.100", "hud.1.2.3.4.5.6.nnnn", "hud.a.x.x.x.x.x.nnnn", "hud.x.x.x.x.x.x.nnn", "hud.x.x.x.x.x.x.nnnq"] {
            assert_eq!(Readout::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn variables_leave_out_what_was_not_given_and_raise_the_alarm_in_a_threshold_range() {
        let all = [
            Condition { stat: "Thirst".into(), status: "Dehydrated".into(), min: 0.0, max: 15.0 },
            Condition { stat: "WearTorso".into(), status: "Injury".into(), min: 250.0, max: 500.0 },
            Condition { stat: "WearTorso".into(), status: "MajorInjury".into(), min: 500.0, max: 700.0 },
        ];
        let v = variables(&Readout { thirst: Some(9), wear: Some([0, 600, 0, 0, 0, 0]), ..Readout::default() }, &all);
        assert_eq!(v.get("stateattributes/[0007]/mainstate"), Some(&Var::Num(MAIN_ALARM)));
        assert_eq!(v.get("stateattributes/[0004]/injuryinfo/torso/severity"), Some(&Var::Num(2.0)));
        assert!(!v.contains_key("stateattributes/[0000]/active") && !v.contains_key("stateattributes/[0006]/active"));
    }
}

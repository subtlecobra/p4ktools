//! Mannequin animation databases ('.adb') of seats: SeatState fragments, sequences EnterIdle / Exit, skipState from the seat access
//! entity.

use std::collections::HashSet;

use crate::cryxml;
use crate::error::*;
use crate::plainxml;

pub const SIT_STATES: [&str; 4] = ["Deploy", "Enter", "Retract", "Select"];
pub const STAND_STATES: [&str; 4] = ["Deselect", "Deploy", "Exit", "Retract"];

#[derive(Debug, Clone)]
pub struct AdbOption {
    /// The fragment's name (`FragmentID`): the element its fragments are listed under.
    pub id: String,
    /// Which of the fragment's animation layers names the clip, from 0; the clips of one layer play one after another.
    pub layer: usize,
    pub tags: Vec<String>,
    pub frag: String,
    pub anim: String,
    pub speed: f64,
}

/// An entrance state: (skipState, fragmentTags, deployRetractFragmentTags).
pub type Skip = (String, String, String);

pub fn enter_default() -> Skip {
    ("SkipDeploy".into(), String::new(), String::new())
}
pub fn exit_default() -> Skip {
    ("SkipRetract".into(), String::new(), String::new())
}

pub fn parse_adb(data: &[u8]) -> Result<Vec<AdbOption>> {
    let root = if cryxml::is_cryxmlb(data) {
        cryxml::parse(data)?
    } else {
        plainxml::parse(data).map_err(|e| Error::msg(format!("bad adb: {}", e)))?
    };
    let mut lists = vec![];
    root.iter("FragmentList", &mut lists);
    let frags = lists
        .iter()
        .flat_map(|list| &list.children)
        .flat_map(|id| id.children.iter().filter(|f| f.tag == "Fragment").map(move |f| (id.tag.as_str(), f)));
    let mut out = vec![];
    for (id, frag) in frags {
        let tags: Vec<String> = frag
            .get("Tags")
            .unwrap_or("")
            .split('+')
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .collect();
        let mut layers = vec![];
        frag.iter("AnimLayer", &mut layers);
        let ans = layers.iter().enumerate().flat_map(|(n, layer)| layer.children.iter().filter(|c| c.tag == "Animation").map(move |a| (n, a)));
        for (layer, an) in ans {
            if let Some(name) = an.get("name") {
                if name.is_empty() {
                    continue;
                }
                let speed = match an.get("speed") {
                    None | Some("") => 1.0,
                    Some(s) => s.trim().parse::<f64>().unwrap_or(1.0),
                };
                out.push(AdbOption {
                    id: id.to_owned(),
                    layer,
                    tags: tags.clone(),
                    frag: frag.get("FragTags").unwrap_or("").to_string(),
                    anim: name.to_lowercase(),
                    speed,
                });
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
pub struct StateOption {
    pub anim: String,
    pub speed: f64,
    pub state: String,
}

impl StateOption {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({"anim": self.anim, "speed": self.speed, "state": self.state})
    }
}

/// `{sit, stand}` JSON of the pair `seat_sequences` returns.
pub fn sequences_json(seqs: &(Vec<StateOption>, Vec<StateOption>)) -> serde_json::Value {
    serde_json::json!({"sit": seqs.0.iter().map(StateOption::to_json).collect::<Vec<_>>(), "stand": seqs.1.iter().map(StateOption::to_json).collect::<Vec<_>>()})
}

fn lset(s: &str) -> HashSet<String> {
    s.split('+')
        .filter(|t| !t.is_empty())
        .map(|t| t.to_lowercase())
        .collect()
}

/// The best matching option of fragment `state` for a seat with mannequin class tag `class_tag`.
pub fn state_option(
    options: &[AdbOption],
    class_tag: &str,
    state: &str,
    request: &[String],
    loose: bool,
) -> Option<StateOption> {
    let ct = class_tag.to_lowercase();
    let st = state.to_lowercase();
    let req: HashSet<String> = request
        .iter()
        .filter(|r| !r.is_empty())
        .map(|r| r.to_lowercase())
        .collect();
    let stricts: &[bool] = if loose { &[true, false] } else { &[true] };
    for &strict in stricts {
        let sets: [(HashSet<String>, bool); 3] = [
            (
                [ct.clone(), "player".to_string()].into_iter().collect(),
                true,
            ),
            ([ct.clone(), "ai".to_string()].into_iter().collect(), true),
            (["player".to_string()].into_iter().collect(), false),
        ];
        for (allowed, specific) in sets.iter() {
            let mut best: Option<((usize, i64), &AdbOption)> = None;
            for o in options {
                let ft = lset(&o.frag);
                let tags: HashSet<String> = o.tags.iter().map(|t| t.to_lowercase()).collect();
                let extra_ok = ft.iter().filter(|t| **t != st).all(|t| req.contains(t));
                if ft.contains(&st)
                    && (extra_ok || !strict)
                    && tags.is_subset(allowed)
                    && (tags.contains(&ct) || !*specific)
                {
                    let second = if strict {
                        ft.intersection(&req).count() as i64
                    } else {
                        -(ft.len() as i64)
                    };
                    let key = (tags.len(), second);
                    // the first of equal keys wins
                    if best.is_none_or(|(k, _)| key > k) {
                        best = Some((key, o));
                    }
                }
            }
            if let Some((_, o)) = best {
                return Some(StateOption {
                    anim: o.anim.clone(),
                    speed: o.speed,
                    state: state.to_string(),
                });
            }
        }
    }
    None
}

/// (sit, stand): the clips the engine plays, in order, when somebody sits down / stands up.
pub fn seat_sequences(
    options: &[AdbOption],
    class_tag: &str,
    templates: &[String],
    enter: &Skip,
    exit: &Skip,
    loose: bool,
) -> (Vec<StateOption>, Vec<StateOption>) {
    let mut res: Vec<Vec<StateOption>> = vec![];
    for (states, ent) in [(&SIT_STATES, enter), (&STAND_STATES, exit)] {
        let dropped: &[&str] = match ent.0.to_lowercase().as_str() {
            "skipdeploy" => &["Deploy"],
            "skipretract" => &["Retract"],
            "skipboth" => &["Deploy", "Retract"],
            _ => &[],
        };
        let mut seq: Vec<StateOption> = vec![];
        for st in states.iter() {
            let mut req: Vec<String> = templates.to_vec();
            req.extend(
                ent.1
                    .split('+')
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned),
            );
            if *st == "Deploy" || *st == "Retract" {
                req.extend(
                    ent.2
                        .split('+')
                        .filter(|t| !t.is_empty())
                        .map(str::to_owned),
                );
            }
            let o = if dropped.contains(st) {
                None
            } else {
                state_option(options, class_tag, st, &req, loose)
            };
            if let Some(o) = o {
                if !seq
                    .last()
                    .is_some_and(|l| l.anim == o.anim && l.speed == o.speed)
                {
                    seq.push(o);
                }
            }
        }
        res.push(seq);
    }
    let stand = res.pop().unwrap();
    let sit = res.pop().unwrap();
    if sit.is_empty() && stand.is_empty() {
        let alt = |names: &[&str]| -> Vec<StateOption> {
            names
                .iter()
                .filter_map(|st| state_option(options, class_tag, st, &[], false))
                .collect()
        };
        return (alt(&["Open"]), alt(&["Close"]));
    }
    (sit, stand)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_is_named_with_its_fragment_and_layer() {
        let xml = br#"<AnimDB><FragmentList><reload><Fragment Tags="gun+stocked" FragTags="ammo_empty">
            <AnimLayer><Blend/><Animation name="a_add" speed="1.2"/><Blend/><Animation name="b_add"/></AnimLayer>
            <AnimLayer><Blend/><Animation name="c"/></AnimLayer>
            </Fragment></reload><fire><Fragment Tags=""><AnimLayer><Animation name="d"/></AnimLayer></Fragment></fire></FragmentList></AnimDB>"#;
        let got: Vec<(String, usize, String, f64)> = parse_adb(xml).unwrap().into_iter().map(|o| (o.id, o.layer, o.anim, o.speed)).collect();
        let row = |id: &str, layer, anim: &str, speed| (id.to_owned(), layer, anim.to_owned(), speed);
        assert_eq!(got, [row("reload", 0, "a_add", 1.2), row("reload", 0, "b_add", 1.0), row("reload", 1, "c", 1.0), row("fire", 0, "d", 1.0)]);
    }
}

//! What a viewer can use of a class's sounds: each audio trigger of its records under the part it plays (a weapon's
//! shot, a ship's engine loop, a missile's flight), from the entries of `shipsounds`.
//!
//! The part comes from the DataCore field that holds the trigger.  An entity's effects hold many different things in one
//! field, so for those it comes from the trigger's name (INFERRED from the names, as is indoor / outdoor of a report).

use serde_json::Value;

use crate::shipsounds::Entry;

/// `(end of the field path, role)`; the first that fits wins.  Paths are compared without their `[]`.
const FIELDS: &[(&str, &str)] = &[
    ("fireaudiotrigger", "fire"),
    ("startfireoneshotaudiotrigger", "fire"),
    ("startfireaudiotrigger", "fireStart"),
    ("startfireloopaudiotrigger", "fireStart"),
    ("fireactions.startaudiotrigger", "fireStart"),
    ("nlpcaudiotriggers.startaudiotrigger", "fireStart"),
    ("stopfireaudiotrigger", "fireStop"),
    ("fireactions.stopaudiotrigger", "fireStop"),
    ("nlpcaudiotriggers.stopaudiotrigger", "fireStop"),
    ("beamgroup.beamloopaudiotrigger", "beam"),
    ("reportaudiotrigger", "report"),
    ("explosionparams.sound", "explosion"),
    ("audioparams.releaseaudiotrigger", "launch"),
    ("audioparams.engineigniteaudiotrigger", "ignite"),
    ("audioparams.trailaudiotrigger", "flight"),
    ("thrusterloopstart", "engine"),
    ("thrusterparams.startloop", "engine"),
    ("spoolupstarted", "engineOn"),
    ("spooldownstarted", "engineOff"),
    ("afterburnerstartloop", "afterburner"),
    ("afterburnerenabledoneshot", "afterburner"),
    ("nlpcparams.movementloopstart", "movement"),
    ("shipmovementrealisticstart", "movement"),
    ("nlpcparams.takeoffoneshot", "takeoff"),
    ("nlpcparams.landingoneshot", "landing"),
    ("nlpcparams.passbyoneshot", "passby"),
    ("shipwideaudioobjects.loopstart", "cabin"),
    ("startrotateaudiotrigger", "turretTurn"),
    // a lift or transit car: what sounds while it moves, as it leaves, as it brakes and as it stands
    ("audio.starttriggerid", "carLoop"),
    ("audio.starttriggeridoneshot", "carStart"),
    ("audio.stoppingtriggerid", "carStopping"),
    ("audio.stoptriggeridoneshot", "carStop"),
];

/// Marks the triggers of a weapon that others hear: the field is under this.
const OTHERS_FIELD: &str = "nlpcaudiotriggers";
const EFFECTS_FIELD: &str = "soundeffects";

/// `(part of the trigger name, role)` for the effects of an entity, the first that fits.  An empty role: none of ours.
const EFFECT_NAMES: &[(&str, &str)] = &[
    ("interdiction", ""),
    ("qdrive_spool", "quantumSpool"),
    ("qdrive_sustain", "quantumTravel"),
    ("qdrive_enter", "quantumEnter"),
    ("qdrive_exit", "quantumExit"),
    ("control_power_on", "powerOn"),
    ("control_power_off", "powerOff"),
    ("button", ""),
    ("ui_", ""),
    ("_open", "open"),
    ("_close", "close"),
];

#[derive(Debug, Clone, PartialEq)]
pub struct RoleSound {
    pub role: &'static str,
    /// The audio trigger (ATL) name.
    pub trigger: String,
    /// Metres it was authored to carry.
    pub radius: Option<f64>,
    pub looped: bool,
    /// The game's switches its record sets, `(group, value)`.
    pub switches: Vec<(String, String)>,
    /// Heard by others than who holds or flies it.
    pub others: bool,
    /// A report's tail indoors or outdoors, from its name.
    pub indoors: Option<bool>,
}

/// The role of the trigger `field` holds.
pub fn role(field: &str, trigger: &str) -> Option<&'static str> {
    let field = field.to_ascii_lowercase().replace("[]", "");
    if field.contains(EFFECTS_FIELD) {
        let name = trigger.to_ascii_lowercase();
        if name.starts_with("stop_") {
            return None;
        }
        return EFFECT_NAMES.iter().find(|(part, _)| name.contains(part)).map(|f| f.1).filter(|r| !r.is_empty());
    }
    // a path ends at a whole part: `stopfireaudiotrigger` is not `fireaudiotrigger`
    let ends = |end: &str| field.strip_suffix(end).is_some_and(|before| before.is_empty() || before.ends_with('.'));
    // some cars name an event that only stops another: nothing of its own to hear
    let found = FIELDS.iter().find(|(end, _)| ends(end)).map(|f| f.1);
    found.filter(|r| !(r.starts_with("car") && trigger.to_ascii_lowercase().starts_with("stop_")))
}

/// The sounds of the entries that have a role, each `(role, trigger, others)` once.
pub fn role_sounds(entries: &[Entry]) -> Vec<RoleSound> {
    let mut out: Vec<RoleSound> = Vec::new();
    for entry in entries {
        let text = |key: &str| entry.get(key).and_then(Value::as_str).unwrap_or_default();
        let (field, trigger) = (text("field"), text("trigger"));
        let Some(role) = role(field, trigger) else { continue };
        if entry.get("silent").is_some() {
            continue;
        }
        let others = field.to_ascii_lowercase().contains(OTHERS_FIELD);
        if out.iter().any(|s| s.role == role && s.trigger == trigger && s.others == others) {
            continue;
        }
        let switches = entry
            .get("params")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| p.as_str()?.strip_prefix("switch ")?.split_once(':'))
            .map(|(g, v)| (g.to_string(), v.to_string()))
            .collect();
        let name = trigger.to_ascii_uppercase();
        let indoors = match role {
            "report" if name.contains("_INT_") => Some(true),
            "report" if name.contains("_EXT_") => Some(false),
            _ => None,
        };
        out.push(RoleSound {
            role,
            trigger: trigger.to_string(),
            radius: entry.get("radius").and_then(Value::as_f64),
            looped: text("kind") == "loop",
            switches,
            others,
            indoors,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_field_says_the_role() {
        for (field, role_of) in [
            ("fireActions[].fireAudioTrigger", Some("fire")),
            ("fireActions[].startFireAudioTrigger", Some("fireStart")),
            ("fireActions[].NLPCAudioTriggers.stopAudioTrigger", Some("fireStop")),
            ("explosionParams.sound", Some("explosion")),
            ("explosionParams.failedSound", None),
            ("audioParams.trailAudioTrigger", Some("flight")),
            ("thrusterParams[].thrusterLoopStart", Some("engine")),
            ("fireActions[].switchFireModeAudioTrigger", None),
        ] {
            assert_eq!(role(field, "Play_Made_Up"), role_of, "{field}");
        }
    }

    #[test]
    fn an_effect_is_told_by_its_name() {
        let field = "entityEffects.soundEffects.triggerEffects[]";
        assert_eq!(role(field, "Play_QDrive_Enter"), Some("quantumEnter"));
        assert_eq!(role(field, "Play_QDrive_Interdiction_Exit"), None);
        assert_eq!(role("audio.startTriggerID", "Play_Made_Up"), Some("carLoop"));
        assert_eq!(role("audio.stoppingTriggerID", "Stop_Made_Up"), None);
        assert_eq!(role(field, "Play_Made_Up_Door_Open"), Some("open"));
        assert_eq!(role(field, "Play_UI_Made_Up_Open"), None);
        assert_eq!(role(field, "Stop_Made_Up_Close"), None);
    }

    #[test]
    fn entries_become_role_sounds_once_with_their_switches() {
        let entry = |field: &str, trigger: &str, kind: &str| {
            json!({"field": field, "trigger": trigger, "kind": kind, "radius": 50.0, "params": ["Some_Rtpc", "switch SW_Made_Up:Small"]})
                .as_object()
                .unwrap()
                .clone()
        };
        let report = "audioReportEnvironmentParams.reportEnvironments[].reportAudioTrigger";
        let entries = [
            entry("fireActions[].fireAudioTrigger", "Play_Made_Up", "oneshot"),
            entry("fireActions[].fireAudioTrigger", "Play_Made_Up", "oneshot"),
            entry(report, "Play_Report_INT_Small", "oneshot"),
            entry("pickupTrigger", "Play_Other", "oneshot"),
        ];
        let sounds = role_sounds(&entries);
        assert_eq!(sounds.iter().map(|s| (s.role, s.indoors)).collect::<Vec<_>>(), [("fire", None), ("report", Some(true))]);
        assert_eq!(sounds[0].switches, [("SW_Made_Up".to_string(), "Small".to_string())]);
        assert_eq!((sounds[0].radius, sounds[0].looped, sounds[0].others), (Some(50.0), false, false));
    }
}

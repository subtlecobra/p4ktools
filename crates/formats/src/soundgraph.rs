//! What the sound objects of a bank do with each other: which play one of their children, which all, which the one a
//! switch names, how loud each is and whether it loops.  `bnk` reads who plays what; this reads how (bank version 154).
//!
//! EMPIRICAL on the live archive:
//!
//! * After the direct parent id of the node parameters (see `bnk`) come a flag byte and the property bundle: u8 count, that
//!   many u8 ids, that many 4-byte values.  Property 0 is the volume in dB (f32), 74 the loop count (u32, 0 = for ever) and
//!   75 the id of an attenuation object (all 24,428 values of 75 name one).  The names are INFERRED from the values.
//! * A switch container ends with its child list (u32 count and ids), u32 groups of {u32 value, u32 count, ids} and u32
//!   parameter records of 13 bytes.  The 10 bytes before the child list are u8 group type, u32 group, u32 default value
//!   and u8 continuous.  The children are the objects that name it as parent, which is how the list is found: a tail is
//!   only accepted when it ends exactly at the object's end.
//! * Random / sequence and layer containers need nothing but their children.

use std::collections::{HashMap, HashSet};

use crate::bnk::{T_LAYER, T_MIXER, T_RANSEQ, T_SOUND, T_SWITCH};
use crate::error::{u32_at, Result};

/// The only bank version these layouts were checked against.
pub const BANK_VERSION: u32 = 154;

const PROP_VOLUME: u8 = 0;
const PROP_LOOP: u8 = 74;
/// Where the node parameters start in the body of a sound and of a container.
const SOUND_PARAMS: usize = 22;
const CONTAINER_PARAMS: usize = 4;
/// From the start of the node parameters' effect list to the property count: the parent id and the flags before it.
const AFTER_EFFECTS: usize = 10;
const EFFECT_BYTES: usize = 6;
const PROP_BYTES: usize = 5;
const SWITCH_HEAD_BYTES: usize = 10;
const SWITCH_PARAM_BYTES: usize = 13;
const STREAM_EMBEDDED: u8 = 0;
/// The Vorbis source plugin.
const PLUGIN_VORBIS: u32 = 0x0004_0001;
/// A list longer than this is a misread.
const MAX_IDS: usize = 4096;

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// A sound: the media it plays (None for a generator) and whether the media is in this bank.
    Sound { media: Option<u32>, embedded: bool },
    /// Plays one of its children.
    Random,
    /// Plays the children of the value the game gives `group`.
    Switch { group: u32, default: u32, values: Vec<(u32, Vec<u32>)> },
    /// Plays all its children.
    Layer,
    /// Groups its children; played as a whole, all of them.
    Mixer,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub kind: Kind,
    pub volume_db: f32,
    /// How many times it plays; 0 is for ever.
    pub loops: Option<u32>,
}

/// `(volume dB, loop count)` from the property bundle of the node parameters at `start`.
fn props(body: &[u8], start: usize) -> (f32, Option<u32>) {
    let none = (0.0, None);
    let Some(&effects) = body.get(start + 1) else { return none };
    let effects = effects as usize;
    let list = if effects > 0 { 1 + EFFECT_BYTES * effects + 1 } else { 1 };
    let at = start + 2 + list + AFTER_EFFECTS;
    let Some(&count) = body.get(at) else { return none };
    let count = count as usize;
    let ids = at + 1;
    if ids + PROP_BYTES * count > body.len() {
        return none;
    }
    let mut out = none;
    for i in 0..count {
        let Ok(value) = u32_at(body, ids + count + 4 * i) else { break };
        match body[ids + i] {
            PROP_VOLUME => {
                let db = f32::from_bits(value);
                if db.is_finite() {
                    out.0 = db;
                }
            }
            PROP_LOOP => out.1 = Some(value),
            _ => {}
        }
    }
    out
}

/// u32 count and ids at `at`, when every id is one of `of`: (ids, offset after).
fn members(body: &[u8], at: usize, of: &HashSet<u32>) -> Option<(Vec<u32>, usize)> {
    let count = u32_at(body, at).ok()? as usize;
    if count > MAX_IDS {
        return None;
    }
    let ids: Vec<u32> = (0..count).map(|i| u32_at(body, at + 4 + 4 * i).ok()).collect::<Option<_>>()?;
    ids.iter().all(|id| of.contains(id)).then_some((ids, at + 4 + 4 * count))
}

/// The switch of a container whose children are `children`, read from its tail.
fn switch_of(body: &[u8], children: &HashSet<u32>) -> Option<Kind> {
    if children.is_empty() {
        return None;
    }
    // the first place where the whole tail reads: a group of one child looks like the list of an only child
    (CONTAINER_PARAMS + SWITCH_HEAD_BYTES..body.len()).find_map(|at| {
        let (listed, mut pos) = members(body, at, children)?;
        if listed.len() != children.len() || listed.iter().collect::<HashSet<_>>().len() != children.len() {
            return None;
        }
        let groups = u32_at(body, pos).ok()? as usize;
        pos += 4;
        if groups > MAX_IDS {
            return None;
        }
        let mut values = Vec::with_capacity(groups);
        for _ in 0..groups {
            let value = u32_at(body, pos).ok()?;
            let (ids, next) = members(body, pos + 4, children)?;
            values.push((value, ids));
            pos = next;
        }
        let params = u32_at(body, pos).ok()? as usize;
        // an only child's own group followed by zeros reads as a switch that gives no value anything
        if values.iter().all(|v| v.1.is_empty()) || params > MAX_IDS || pos + 4 + SWITCH_PARAM_BYTES * params != body.len() {
            return None;
        }
        let head = at - SWITCH_HEAD_BYTES;
        Some(Kind::Switch { group: u32_at(body, head + 1).ok()?, default: u32_at(body, head + 5).ok()?, values })
    })
}

/// The sound objects of one bank by id.  `children` says which objects name each as their parent (from `bnk`).  A switch
/// whose tail does not read is taken as a random container, so that one of its variants still sounds.
pub fn parse_nodes(objects: &[(u8, &[u8])], children: &HashMap<u32, HashSet<u32>>) -> Result<HashMap<u32, Node>> {
    let empty = HashSet::new();
    let mut out = HashMap::new();
    for &(ty, body) in objects {
        let (kind, params) = match ty {
            T_SOUND => {
                let (Ok(plugin), Some(&stream), Ok(media)) = (u32_at(body, 4), body.get(8), u32_at(body, 9)) else { continue };
                let media = (plugin == PLUGIN_VORBIS).then_some(media);
                (Kind::Sound { media, embedded: stream == STREAM_EMBEDDED }, SOUND_PARAMS)
            }
            T_RANSEQ => (Kind::Random, CONTAINER_PARAMS),
            T_LAYER => (Kind::Layer, CONTAINER_PARAMS),
            T_MIXER => (Kind::Mixer, CONTAINER_PARAMS),
            T_SWITCH => {
                let Ok(id) = u32_at(body, 0) else { continue };
                (switch_of(body, children.get(&id).unwrap_or(&empty)).unwrap_or(Kind::Random), CONTAINER_PARAMS)
            }
            _ => continue,
        };
        let (volume_db, loops) = props(body, params);
        out.insert(u32_at(body, 0)?, Node { kind, volume_db, loops });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn le(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    /// Node parameters with no effects and the given properties.
    fn params(props: &[(u8, u32)]) -> Vec<u8> {
        let mut b = vec![0, 0, 0];
        b.extend([0; AFTER_EFFECTS]);
        b.push(props.len() as u8);
        b.extend(props.iter().map(|p| p.0));
        b.extend(props.iter().flat_map(|p| p.1.to_le_bytes()));
        b
    }

    fn sound(id: u32, plugin: u32, stream: u8, media: u32, props: &[(u8, u32)]) -> Vec<u8> {
        let mut b = le(&[id, plugin]);
        b.push(stream);
        b.extend(media.to_le_bytes());
        b.resize(SOUND_PARAMS, 0);
        b.extend(params(props));
        b
    }

    fn switch(id: u32, group: u32, default: u32, children: &[u32], values: &[(u32, &[u32])]) -> Vec<u8> {
        let mut b = le(&[id]);
        b.extend(params(&[]));
        b.push(0);
        b.extend(le(&[group, default]));
        b.push(0);
        b.extend(le(&[children.len() as u32]));
        b.extend(le(children));
        b.extend(le(&[values.len() as u32]));
        for (value, ids) in values {
            b.extend(le(&[*value, ids.len() as u32]));
            b.extend(le(ids));
        }
        b.extend(le(&[1]));
        b.extend([0; SWITCH_PARAM_BYTES]);
        b
    }

    #[test]
    fn a_sound_has_its_media_volume_and_loop() {
        let looped = sound(5, PLUGIN_VORBIS, 1, 900, &[(PROP_VOLUME, (-6.0f32).to_bits()), (PROP_LOOP, 0)]);
        let tone = sound(6, 0x0065_0002, 0, 901, &[]);
        let nodes = parse_nodes(&[(T_SOUND, &looped), (T_SOUND, &tone)], &HashMap::new()).unwrap();
        assert_eq!(nodes[&5], Node { kind: Kind::Sound { media: Some(900), embedded: false }, volume_db: -6.0, loops: Some(0) });
        assert_eq!(nodes[&6].kind, Kind::Sound { media: None, embedded: true });
    }

    #[test]
    fn a_switch_tells_which_children_each_value_plays() {
        let body = switch(9, 100, 7, &[1, 2, 3], &[(7, &[1]), (8, &[2, 3])]);
        let children = HashMap::from([(9, HashSet::from([1, 2, 3]))]);
        let nodes = parse_nodes(&[(T_SWITCH, &body)], &children).unwrap();
        assert_eq!(nodes[&9].kind, Kind::Switch { group: 100, default: 7, values: vec![(7, vec![1]), (8, vec![2, 3])] });
    }

    #[test]
    fn a_switch_of_an_only_child_and_one_that_does_not_read() {
        let body = switch(9, 100, 7, &[1], &[(7, &[1])]);
        let children = HashMap::from([(9, HashSet::from([1]))]);
        let nodes = parse_nodes(&[(T_SWITCH, &body)], &children).unwrap();
        assert!(matches!(&nodes[&9].kind, Kind::Switch { group: 100, default: 7, values } if values.len() == 1));
        for cut in [0, 4, body.len() - 1] {
            let nodes = parse_nodes(&[(T_SWITCH, &body[..cut])], &children).unwrap();
            assert!(nodes.values().all(|n| n.kind == Kind::Random));
        }
    }

    #[test]
    fn a_property_list_past_the_end_is_ignored() {
        let mut body = sound(5, PLUGIN_VORBIS, 2, 900, &[(PROP_VOLUME, 1.0f32.to_bits())]);
        body.truncate(body.len() - 1);
        let nodes = parse_nodes(&[(T_SOUND, &body)], &HashMap::new()).unwrap();
        assert_eq!((nodes[&5].volume_db, nodes[&5].loops), (0.0, None));
    }
}

//! What the sound objects of a bank do with each other: which play one of their children, which all, which the one a
//! switch names, how loud each is and whether it loops.  `bnk` reads who plays what; this reads how (bank version 154).
//!
//! EMPIRICAL on the live archive:
//!
//! * After the direct parent id of the node parameters (see `bnk`) come a flag byte and the property bundle: u8 count, that
//!   many u8 ids, that many 4-byte values.  Property 0 is the volume in dB (f32), 74 the loop count (u32, 0 = for ever) and
//!   75 the id of an attenuation object (all 24,428 values of 75 name one).  The names are INFERRED from the values.
//! * Property 5 is a make-up gain in dB, added to the volume.
//! * A switch container ends with its child list (u32 count and ids), u32 groups of {u32 value, u32 count, ids} and u32
//!   parameter records of 13 bytes.  The 10 bytes before the child list are u8 group type, u32 group, u32 default value
//!   and u8 continuous.  The children are the objects that name it as parent, which is how the list is found: a tail is
//!   only accepted when it ends exactly at the object's end.
//! * The property bundle is followed by the ranged one: u8 count, the ids, then (f32 least, f32 most) per id, added at
//!   each play.  Properties 0 volume (dB), 1 pitch (cents), 2 low pass and 3 high pass (0..100), 34 start delay (s).
//! * A random / sequence container holds, before its child list, 24 bytes: u16 loop count, two u16, three f32 (transition
//!   time and spread), u16 how many not to repeat, u8 transition, u8 shuffle, u8 mode (0 random, 1 sequence), u8 flags.
//!   After it: u16 count and (u32 child, i32 weight) per entry, to the object's end.
//! * A play action's bundles start at byte 11: property 58 is its delay (u32 ms; ranged: least and most), 59 its fade in
//!   (u32 ms), 60 the chance it plays at all (f32 percent).
//! * An attenuation object: u32 id, u8 height spread, u8 cone [20 bytes of cone settings], 19 curve slots (dry volume,
//!   two sends, low pass, high pass, ...; an index past the curves is none), u8 curve count, curves {u8 scaling, u16
//!   points, (f32 distance, f32 value, u32 interpolation)}, then its RTPCs.  A curve with scaling 2 holds linear gain
//!   offsets: the gain is 1 + value (the values found give round dB: -3, -6, silence at -1).
//! * A layer (blend) container ends with its child list, a u32 layer count and per layer: u32 id, its RTPCs (u16 count,
//!   each u32 parameter, u8 type, u8 accumulation, a variable-length property id, u32 curve id, u8 scaling, u16 points),
//!   u32 the parameter it crossfades by, u8 its type, u32 child count and per child: u32 id, u32 points, then (f32
//!   value, f32 gain, u32 interpolation); after the last layer one byte.
//! * `Init.bnk`'s `STMG` chunk holds the game parameters: u32 count, then {u32 id, f32 default, u32 ramp kind, f32 up,
//!   f32 down, u8 built-in (1: the distance to the listener)}.

use std::collections::{HashMap, HashSet};

use crate::bnk::{T_LAYER, T_MIXER, T_RANSEQ, T_SOUND, T_SWITCH};
use crate::error::{u16_at, u32_at, Result};

/// The only bank version these layouts were checked against.
pub const BANK_VERSION: u32 = 154;

const PROP_VOLUME: u8 = 0;
const PROP_PITCH: u8 = 1;
const PROP_LOWPASS: u8 = 2;
const PROP_HIGHPASS: u8 = 3;
/// Make-up gain, dB: it adds to the volume.  INFERRED from the values (-96 to 25, beside 6, which reads as the 0 to 100 priority).
const PROP_MAKEUP_GAIN: u8 = 5;
const PROP_DELAY: u8 = 34;
const PROP_LOOP: u8 = 74;
const PROP_ATTENUATION: u8 = 75;
const ACTION_DELAY: u8 = 58;
const ACTION_FADE: u8 = 59;
const ACTION_CHANCE: u8 = 60;
const ACTION_PROPS: usize = 11;
const MS_PER_S: f32 = 1000.0;
const RANGE_BYTES: usize = 9;
const RANSEQ_HEAD_BYTES: usize = 24;
const RANSEQ_AVOID: usize = 18;
const RANSEQ_SHUFFLE: usize = 21;
const RANSEQ_MODE: usize = 22;
const MODE_SEQUENCE: u8 = 1;
const PLAYLIST_BYTES: usize = 8;
const CONE_BYTES: usize = 20;
const CURVE_SLOTS: usize = 19;
const SLOT_VOLUME: usize = 0;
const SLOT_SEND: usize = 1;
const SLOT_LOWPASS: usize = 3;
const SLOT_HIGHPASS: usize = 4;
const POINT_BYTES: usize = 12;
/// A layer RTPC between its property id and its points: the curve's id and scaling.
const RTPC_CURVE_BYTES: usize = 5;
/// Its parameter, type and accumulation, before the property id.
const RTPC_HEAD_BYTES: usize = 6;
const VAR_MORE: u8 = 0x80;
const RTPC_GAME_PARAMETER: u8 = 0;
const MAX_LAYERS: usize = 64;
const PARAMETER_BYTES: usize = 21;
const PARAMETER_BUILT_IN: usize = 20;
const BUILT_IN_DISTANCE: u8 = 1;
const BUILT_IN_MOST: u8 = 12;
const RAMP_MOST: u32 = 2;
const MAX_POINTS: usize = 256;
const MAX_RTPCS: usize = 64;
const RTPC_TYPE_MOST: u8 = 4;
const RTPC_ACCUM_MOST: u8 = 6;
const SCALING_MOST: u8 = 4;
const INTERP_MOST: u32 = 9;
const SILENT_DB: f32 = -96.0;
const DB_PER_DECADE: f32 = 20.0;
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
const SCALING_DB: u8 = 2;
/// The Vorbis source plugin.
const PLUGIN_VORBIS: u32 = 0x0004_0001;
/// A list longer than this is a misread.
const MAX_IDS: usize = 4096;

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// A sound: the media it plays (None for a generator) and whether the media is in this bank.
    Sound { media: Option<u32>, embedded: bool },
    /// Plays one of its children: by weight, or in turn; `unique` if it is not to play the same twice in a row.
    Random { weights: Vec<(u32, i32)>, sequence: bool, unique: bool },
    /// Plays the children of the value the game gives `group`.
    Switch { group: u32, default: u32, values: Vec<(u32, Vec<u32>)> },
    /// Plays all its children, each as loud as its crossfades say.
    Layer { blends: Vec<Blend> },
    /// Groups its children; played as a whole, all of them.
    Mixer,
}

/// What shapes one playing of a sound: added up along the objects above it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Shape {
    /// dB.
    pub volume: f32,
    /// Cents.
    pub pitch: f32,
    /// The game's filter amounts, 0 clear to 100.
    pub lowpass: f32,
    pub highpass: f32,
    /// Seconds before it starts.
    pub delay: f32,
}

impl Shape {
    pub fn plus(self, o: Shape) -> Shape {
        Shape {
            volume: self.volume + o.volume,
            pitch: self.pitch + o.pitch,
            lowpass: self.lowpass + o.lowpass,
            highpass: self.highpass + o.highpass,
            delay: self.delay + o.delay,
        }
    }

    fn set(&mut self, id: u8, value: f32) {
        if !value.is_finite() {
            return;
        }
        match id {
            PROP_VOLUME => self.volume = value,
            PROP_PITCH => self.pitch = value,
            PROP_LOWPASS => self.lowpass = value,
            PROP_HIGHPASS => self.highpass = value,
            PROP_DELAY => self.delay = value,
            _ => {}
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub kind: Kind,
    pub shape: Shape,
    /// The least and most each play adds to `shape`, at random.
    pub least: Shape,
    pub most: Shape,
    /// How many times it plays; 0 is for ever.
    pub loops: Option<u32>,
    /// Its attenuation object, when it sets one.
    pub attenuation: Option<u32>,
    /// What game parameters do to it.
    pub curves: Vec<ParameterCurve>,
}

/// What a parameter's curve changes, and so what the curve's values are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turns {
    /// Linear gain.
    Volume,
    /// Cents added.
    Pitch,
    /// The game's filter amounts added, 0 to 100.
    Lowpass,
    Highpass,
}

impl Turns {
    fn of(property: u32) -> Option<Turns> {
        match u8::try_from(property).ok()? {
            PROP_VOLUME => Some(Turns::Volume),
            PROP_PITCH => Some(Turns::Pitch),
            PROP_LOWPASS => Some(Turns::Lowpass),
            PROP_HIGHPASS => Some(Turns::Highpass),
            _ => None,
        }
    }
}

/// What a game parameter does to a node, by the parameter's value.
#[derive(Debug, Clone, PartialEq)]
pub struct ParameterCurve {
    pub parameter: u32,
    pub turns: Turns,
    pub curve: Vec<Point>,
}

/// The property and ranged bundles at `at`: `(id, value)` and `(id, least, most)`, whole lists or nothing.
type Bundles = (Vec<(u8, u32)>, Vec<(u8, u32, u32)>);

fn bundles(body: &[u8], at: usize) -> Bundles {
    let mut out = Bundles::default();
    let Some(&count) = body.get(at) else {
        return out;
    };
    let count = count as usize;
    let ids = at + 1;
    let Some(values) = body.get(ids..ids + PROP_BYTES * count) else {
        return out;
    };
    out.0 = (0..count).filter_map(|i| Some((values[i], u32_at(values, count + 4 * i).ok()?))).collect();
    let at = ids + PROP_BYTES * count;
    let Some(&count) = body.get(at) else {
        return out;
    };
    let count = count as usize;
    let Some(values) = body.get(at + 1..at + 1 + RANGE_BYTES * count) else {
        return out;
    };
    out.1 = (0..count).filter_map(|i| Some((values[i], u32_at(values, count + 8 * i).ok()?, u32_at(values, count + 8 * i + 4).ok()?))).collect();
    out
}

/// A node of `kind` with what the bundles of the node parameters at `start` say.
fn node(body: &[u8], start: usize, kind: Kind, limit: usize) -> Node {
    let mut out = Node { kind, shape: Shape::default(), least: Shape::default(), most: Shape::default(), loops: None, attenuation: None, curves: Vec::new() };
    let Some(&effects) = body.get(start + 1) else {
        return out;
    };
    let effects = effects as usize;
    let list = if effects > 0 { 1 + EFFECT_BYTES * effects + 1 } else { 1 };
    let at = start + 2 + list + AFTER_EFFECTS;
    let (set, ranged) = bundles(body, at);
    let after = at + 1 + PROP_BYTES * set.len() + 1 + RANGE_BYTES * ranged.len();
    out.curves = parameter_curves(body.get(..limit).unwrap_or(body), after);
    let mut makeup = 0.0;
    for (id, value) in set {
        match id {
            PROP_MAKEUP_GAIN if f32::from_bits(value).is_finite() => makeup = f32::from_bits(value),
            PROP_LOOP => out.loops = Some(value),
            PROP_ATTENUATION => out.attenuation = Some(value),
            _ => out.shape.set(id, f32::from_bits(value)),
        }
    }
    out.shape.volume += makeup;
    for (id, least, most) in ranged {
        out.least.set(id, f32::from_bits(least));
        out.most.set(id, f32::from_bits(most));
    }
    out
}

/// The curves of the first parameter list that reads at or after `from`: the node's own, which stands after what
/// its properties are followed by.  Each entry is {u32 parameter, u8 type, u8 accumulation, variable-length property id,
/// u32 curve id, u8 scaling, u16 points, points}; properties 0 to 3 are volume, pitch, low pass and high pass, numbered
/// as in the property bundle.
fn parameter_curves(body: &[u8], from: usize) -> Vec<ParameterCurve> {
    (from..body.len()).find_map(|at| rtpc_list(body, at)).unwrap_or_default()
}

/// The list at `at`, or None when no list of at least one entry reads there.
fn rtpc_list(body: &[u8], mut at: usize) -> Option<Vec<ParameterCurve>> {
    let count = u16_at(body, at).ok()? as usize;
    if count == 0 || count > MAX_RTPCS {
        return None;
    }
    at += 2;
    let mut out = Vec::new();
    for _ in 0..count {
        let parameter = u32_at(body, at).ok().filter(|&p| p != 0)?;
        let (ty, accum) = (*body.get(at + 4)?, *body.get(at + 5)?);
        if ty > RTPC_TYPE_MOST || accum > RTPC_ACCUM_MOST {
            return None;
        }
        at += RTPC_HEAD_BYTES;
        let mut property = 0u32;
        loop {
            let byte = *body.get(at)?;
            at += 1;
            property = (property << 7) | u32::from(byte & !VAR_MORE);
            if byte & VAR_MORE == 0 {
                break;
            }
        }
        let scaling = *body.get(at + RTPC_CURVE_BYTES - 1)?;
        let points = u16_at(body, at + RTPC_CURVE_BYTES).ok()? as usize;
        if scaling > SCALING_MOST || points == 0 || points > MAX_RTPCS {
            return None;
        }
        at += RTPC_CURVE_BYTES + 2;
        let mut curve = points_at(body, at, points)?;
        at += POINT_BYTES * points;
        if curve.iter().any(|p| p.interp > INTERP_MOST) || curve.windows(2).any(|w| w[0].at > w[1].at) {
            return None;
        }
        if let (RTPC_GAME_PARAMETER, Some(turns)) = (ty, Turns::of(property)) {
            if turns == Turns::Volume {
                for point in &mut curve {
                    point.value = volume_gain(scaling, point.value);
                }
            }
            out.push(ParameterCurve { parameter, turns, curve });
        }
    }
    Some(out)
}

/// A volume curve's value as linear gain: an offset from unity when the curve is so scaled, else dB.
fn volume_gain(scaling: u8, value: f32) -> f32 {
    if scaling == SCALING_DB {
        (1.0 + value).max(0.0)
    } else if value <= SILENT_DB {
        0.0
    } else {
        10.0f32.powf(value / DB_PER_DECADE)
    }
}

/// When a play action starts what it names.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timing {
    /// Seconds, and the least and most added at random.
    pub delay: f32,
    pub delay_least: f32,
    pub delay_most: f32,
    /// Seconds.
    pub fade: f32,
    /// 0..1.
    pub chance: f32,
}

impl Default for Timing {
    fn default() -> Self {
        Timing { delay: 0.0, delay_least: 0.0, delay_most: 0.0, fade: 0.0, chance: 1.0 }
    }
}

/// The timing of an action object's body; plain for one that sets none.
pub fn timing(body: &[u8]) -> Timing {
    let (set, ranged) = bundles(body, ACTION_PROPS);
    let mut out = Timing::default();
    let seconds = |ms: u32| ms as i32 as f32 / MS_PER_S;
    for (id, value) in set {
        match id {
            ACTION_DELAY => out.delay = seconds(value),
            ACTION_FADE => out.fade = seconds(value),
            ACTION_CHANCE => out.chance = (f32::from_bits(value) / 100.0).clamp(0.0, 1.0),
            _ => {}
        }
    }
    for (id, least, most) in ranged {
        if id == ACTION_DELAY {
            (out.delay_least, out.delay_most) = (seconds(least), seconds(most));
        }
    }
    out
}

/// One point of a curve: the distance in metres, the value there and how it goes on to the next (the game's enum:
/// 0 log3, 1 sine, 2 log1, 3 inverted S, 4 linear, 5 S, 6 exp1, 7 reciprocal sine, 8 exp3, 9 constant).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub at: f32,
    pub value: f32,
    pub interp: u32,
}

/// What distance does to a sound.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Attenuation {
    /// Linear gain by distance (the scaled curves turned into gains).
    pub volume: Vec<Point>,
    /// The game's filter amounts, 0 to 100.
    pub lowpass: Vec<Point>,
    pub highpass: Vec<Point>,
    /// Linear gain by distance of what goes to the reverb of the listener's place (the game-defined send); empty: the
    /// distance takes nothing from it.
    pub send: Vec<Point>,
}

/// The attenuation in an object of type 14; None when its layout does not read.
pub fn attenuation(body: &[u8]) -> Option<(u32, Attenuation)> {
    let id = u32_at(body, 0).ok()?;
    let cone = *body.get(5)?;
    let mut at = match cone {
        0 => 6,
        1 => 6 + CONE_BYTES,
        _ => return None,
    };
    let slots = body.get(at..at + CURVE_SLOTS)?;
    at += CURVE_SLOTS;
    let count = *body.get(at)? as usize;
    at += 1;
    let mut curves = Vec::with_capacity(count);
    for _ in 0..count {
        let scaling = *body.get(at)?;
        let points = u16_at(body, at + 1).ok()? as usize;
        at += 3;
        if points > MAX_POINTS {
            return None;
        }
        let mut curve = Vec::with_capacity(points);
        for _ in 0..points {
            let value = f32::from_bits(u32_at(body, at + 4).ok()?);
            curve.push(Point {
                at: f32::from_bits(u32_at(body, at).ok()?),
                value: if scaling == SCALING_DB { (1.0 + value).max(0.0) } else { value },
                interp: u32_at(body, at + 8).ok()?,
            });
            at += POINT_BYTES;
        }
        curves.push((scaling, curve));
    }
    // the RTPC list must follow
    u16_at(body, at).ok()?;
    let slot = |i: usize| curves.get(slots[i] as usize).map(|c| c.1.clone()).unwrap_or_default();
    Some((id, Attenuation { volume: slot(SLOT_VOLUME), lowpass: slot(SLOT_LOWPASS), highpass: slot(SLOT_HIGHPASS), send: slot(SLOT_SEND) }))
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

/// The playlist of a random or sequence container whose children are `children`, read from its tail.
fn random_of(body: &[u8], children: &HashSet<u32>) -> Kind {
    let plain = Kind::Random { weights: Vec::new(), sequence: false, unique: false };
    if children.is_empty() {
        return plain;
    }
    let found = (CONTAINER_PARAMS + RANSEQ_HEAD_BYTES..body.len()).find_map(|at| {
        let (listed, pos) = members(body, at, children)?;
        let entries = u16_at(body, pos).ok()? as usize;
        if listed.len() != children.len() || pos + 2 + PLAYLIST_BYTES * entries != body.len() {
            return None;
        }
        let weights = (0..entries)
            .map(|i| {
                let entry = pos + 2 + PLAYLIST_BYTES * i;
                let child = u32_at(body, entry).ok().filter(|c| children.contains(c))?;
                Some((child, u32_at(body, entry + 4).ok()? as i32))
            })
            .collect::<Option<Vec<_>>>()?;
        let head = at - RANSEQ_HEAD_BYTES;
        let sequence = body[head + RANSEQ_MODE] == MODE_SEQUENCE;
        let unique = body[head + RANSEQ_SHUFFLE] != 0 || u16_at(body, head + RANSEQ_AVOID).ok()? > 0;
        Some(Kind::Random { weights, sequence, unique })
    });
    found.unwrap_or(plain)
}

/// One child's crossfade by a game parameter: linear gain by the parameter's value.
#[derive(Debug, Clone, PartialEq)]
pub struct Blend {
    pub child: u32,
    pub parameter: u32,
    pub curve: Vec<Point>,
}

/// `count` curve points at `at`.
fn points_at(body: &[u8], at: usize, count: usize) -> Option<Vec<Point>> {
    if count > MAX_POINTS {
        return None;
    }
    (0..count)
        .map(|i| {
            let p = at + POINT_BYTES * i;
            let number = |o| u32_at(body, p + o).ok().map(f32::from_bits);
            Some(Point { at: number(0)?, value: number(4)?, interp: u32_at(body, p + 8).ok()? })
        })
        .collect()
}

/// The layers after the child list, `at` being their count; None unless they read to the container's end.
fn layers_at(body: &[u8], mut at: usize, children: &HashSet<u32>) -> Option<Vec<Blend>> {
    let layers = u32_at(body, at).ok()? as usize;
    at += 4;
    if layers > MAX_LAYERS {
        return None;
    }
    let mut out = Vec::new();
    for _ in 0..layers {
        at += 4;
        let rtpcs = u16_at(body, at).ok()?;
        at += 2;
        for _ in 0..rtpcs {
            at += RTPC_HEAD_BYTES;
            while *body.get(at)? & VAR_MORE != 0 {
                at += 1;
            }
            at += 1 + RTPC_CURVE_BYTES;
            at += 2 + POINT_BYTES * u16_at(body, at).ok()? as usize;
        }
        let parameter = u32_at(body, at).ok()?;
        let by_game = *body.get(at + 4)? == RTPC_GAME_PARAMETER;
        let listed = u32_at(body, at + 5).ok()? as usize;
        at += 9;
        if listed > MAX_IDS {
            return None;
        }
        for _ in 0..listed {
            let child = u32_at(body, at).ok().filter(|c| children.contains(c))?;
            let count = u32_at(body, at + 4).ok()? as usize;
            let curve = points_at(body, at + 8, count)?;
            at += 8 + POINT_BYTES * count;
            if by_game && !curve.is_empty() {
                out.push(Blend { child, parameter, curve });
            }
        }
    }
    (at + 1 == body.len()).then_some(out)
}

/// Where the child list of a layer container begins.
fn layer_start(body: &[u8], children: &HashSet<u32>) -> Option<usize> {
    (CONTAINER_PARAMS..body.len()).find(|&at| members(body, at, children).is_some_and(|(listed, _)| !listed.is_empty() && listed.len() == children.len()))
}

/// The crossfades of a layer container whose children are `children`; none for a tail that does not read.
fn blends_of(body: &[u8], children: &HashSet<u32>) -> Vec<Blend> {
    let found = (CONTAINER_PARAMS..body.len()).find_map(|at| {
        let (listed, pos) = members(body, at, children)?;
        if listed.is_empty() || listed.len() != children.len() {
            return None;
        }
        layers_at(body, pos, children)
    });
    found.unwrap_or_default()
}

/// What a game parameter is when the game has not set it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Parameter {
    pub default: f32,
    /// The middleware's own distance to the listener, in metres.
    pub distance: bool,
}

/// The game parameters in a `STMG` chunk, by id; empty when no table is found.
pub fn parameters(stmg: &[u8]) -> HashMap<u32, Parameter> {
    let table = |at: usize| {
        let count = u32_at(stmg, at).ok()? as usize;
        let records = stmg.get(at + 4..(at + 4).checked_add(PARAMETER_BYTES.checked_mul(count)?)?)?;
        let reads = records.as_chunks::<PARAMETER_BYTES>().0.iter().all(|r| {
            let number = |o| u32_at(r, o).unwrap_or(u32::MAX);
            number(8) <= RAMP_MOST && f32::from_bits(number(4)).is_finite() && r[PARAMETER_BUILT_IN] <= BUILT_IN_MOST
        });
        reads.then_some(records)
    };
    // the longest table: what stands before it (states, switches) has no fixed size
    let records = (0..stmg.len()).filter_map(table).max_by_key(|r| r.len()).unwrap_or_default();
    records
        .as_chunks::<PARAMETER_BYTES>().0.iter()
        .filter_map(|r| {
            let default = f32::from_bits(u32_at(r, 4).ok()?);
            Some((u32_at(r, 0).ok()?, Parameter { default, distance: r[PARAMETER_BUILT_IN] == BUILT_IN_DISTANCE }))
        })
        .collect()
}

/// The sound objects of one bank by id.  `children` says which objects name each as their parent (from `bnk`).  A switch
/// whose tail does not read is taken as a random container, so that one of its variants still sounds.
pub fn parse_nodes(objects: &[(u8, &[u8])], children: &HashMap<u32, HashSet<u32>>) -> Result<HashMap<u32, Node>> {
    let empty = HashSet::new();
    let mut out = HashMap::new();
    for &(ty, body) in objects {
        let (kind, params) = match ty {
            T_SOUND => {
                let (Ok(plugin), Some(&stream), Ok(media)) = (u32_at(body, 4), body.get(8), u32_at(body, 9)) else {
                    continue;
                };
                let media = (plugin == PLUGIN_VORBIS).then_some(media);
                (Kind::Sound { media, embedded: stream == STREAM_EMBEDDED }, SOUND_PARAMS)
            }
            T_RANSEQ => {
                let Ok(id) = u32_at(body, 0) else { continue };
                (random_of(body, children.get(&id).unwrap_or(&empty)), CONTAINER_PARAMS)
            }
            T_LAYER => {
                let Ok(id) = u32_at(body, 0) else { continue };
                (Kind::Layer { blends: blends_of(body, children.get(&id).unwrap_or(&empty)) }, CONTAINER_PARAMS)
            }
            T_MIXER => (Kind::Mixer, CONTAINER_PARAMS),
            T_SWITCH => {
                let Ok(id) = u32_at(body, 0) else { continue };
                let of = children.get(&id).unwrap_or(&empty);
                (switch_of(body, of).unwrap_or_else(|| random_of(&[], of)), CONTAINER_PARAMS)
            }
            _ => continue,
        };
        // a layer container's layers have lists of their own after its children: the node's ends before them
        let limit = match kind {
            Kind::Layer { .. } => layer_start(body, children.get(&u32_at(body, 0)?).unwrap_or(&empty)).unwrap_or(body.len()),
            _ => body.len(),
        };
        out.insert(u32_at(body, 0)?, node(body, params, kind, limit));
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
        b.push(0); // no ranged ones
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
        assert_eq!((&nodes[&5].kind, nodes[&5].shape.volume, nodes[&5].loops), (&Kind::Sound { media: Some(900), embedded: false }, -6.0, Some(0)));
        assert_eq!(nodes[&6].kind, Kind::Sound { media: None, embedded: true });
    }

    #[test]
    fn a_make_up_gain_adds_to_the_volume() {
        let body = sound(5, PLUGIN_VORBIS, 2, 900, &[(PROP_VOLUME, (-6.0f32).to_bits()), (PROP_MAKEUP_GAIN, 8.0f32.to_bits())]);
        let nodes = parse_nodes(&[(T_SOUND, &body)], &HashMap::new()).unwrap();
        assert_eq!(nodes[&5].shape.volume, 2.0);
    }

    #[test]
    fn a_game_parameter_turns_the_volume_by_its_curve() {
        let mut body = sound(5, PLUGIN_VORBIS, 2, 900, &[]);
        body.extend([7, 7, 7]);
        body.extend(1u16.to_le_bytes());
        body.extend(le(&[42]));
        body.extend([RTPC_GAME_PARAMETER, 2, PROP_VOLUME]);
        body.extend(le(&[43]));
        body.push(SCALING_DB);
        body.extend(2u16.to_le_bytes());
        body.extend(le(&[0.0f32.to_bits(), (-1.0f32).to_bits(), 4, 1.0f32.to_bits(), 0.0f32.to_bits(), 4]));
        let nodes = parse_nodes(&[(T_SOUND, &body)], &HashMap::new()).unwrap();
        let [found] = nodes[&5].curves.as_slice() else { panic!("{:?}", nodes[&5].curves) };
        assert_eq!((found.parameter, found.turns, found.curve.iter().map(|p| p.value).collect::<Vec<_>>()), (42, Turns::Volume, vec![0.0, 1.0]));
        // the same list on the pitch keeps its cents as they are
        let at = body.len() - 2 * POINT_BYTES - 2 - RTPC_CURVE_BYTES - 1;
        body[at] = PROP_PITCH;
        let nodes = parse_nodes(&[(T_SOUND, &body)], &HashMap::new()).unwrap();
        assert_eq!((nodes[&5].curves[0].turns, nodes[&5].curves[0].curve[0].value), (Turns::Pitch, -1.0));
        assert_eq!(volume_gain(0, -200.0), 0.0);
        assert!((volume_gain(0, -6.0) - 0.501).abs() < 0.001);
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
            assert!(nodes.values().all(|n| matches!(n.kind, Kind::Random { .. })));
        }
    }

    #[test]
    fn a_property_list_past_the_end_is_ignored() {
        let mut body = sound(5, PLUGIN_VORBIS, 2, 900, &[(PROP_VOLUME, 1.0f32.to_bits())]);
        body.truncate(body.len() - 2); // the ranged count and the last value byte
        let nodes = parse_nodes(&[(T_SOUND, &body)], &HashMap::new()).unwrap();
        assert_eq!((nodes[&5].shape, nodes[&5].loops), (Shape::default(), None));
    }

    /// A bundle pair: `(id, value)` then `(id, least, most)`.
    fn pair(set: &[(u8, u32)], ranged: &[(u8, u32, u32)]) -> Vec<u8> {
        let mut b = vec![set.len() as u8];
        b.extend(set.iter().map(|p| p.0));
        b.extend(set.iter().flat_map(|p| p.1.to_le_bytes()));
        b.push(ranged.len() as u8);
        b.extend(ranged.iter().map(|p| p.0));
        b.extend(ranged.iter().flat_map(|p| le(&[p.1, p.2])));
        b
    }

    #[test]
    fn each_play_may_vary_within_its_ranges() {
        let mut body = sound(5, PLUGIN_VORBIS, 2, 900, &[]);
        body.truncate(SOUND_PARAMS + 3 + AFTER_EFFECTS);
        body.extend(pair(&[(PROP_PITCH, 100f32.to_bits()), (PROP_ATTENUATION, 7)], &[(PROP_VOLUME, (-3f32).to_bits(), 1f32.to_bits())]));
        let nodes = parse_nodes(&[(T_SOUND, &body)], &HashMap::new()).unwrap();
        let n = &nodes[&5];
        assert_eq!((n.shape.pitch, n.least.volume, n.most.volume, n.attenuation), (100.0, -3.0, 1.0, Some(7)));
    }

    #[test]
    fn a_random_container_has_its_weights_and_manner() {
        let mut body = le(&[9]);
        body.extend(params(&[]));
        let mut head = [0u8; RANSEQ_HEAD_BYTES];
        head[RANSEQ_AVOID] = 1;
        head[RANSEQ_MODE] = MODE_SEQUENCE;
        body.extend(head);
        body.extend(le(&[2, 1, 2]));
        body.extend(2u16.to_le_bytes());
        body.extend(le(&[2, 300, 1, 100]));
        let children = HashMap::from([(9, HashSet::from([1, 2]))]);
        let nodes = parse_nodes(&[(T_RANSEQ, &body)], &children).unwrap();
        assert_eq!(nodes[&9].kind, Kind::Random { weights: vec![(2, 300), (1, 100)], sequence: true, unique: true });
    }

    #[test]
    fn an_action_says_when_and_how_surely_it_plays() {
        let mut body = le(&[77]);
        body.resize(ACTION_PROPS, 0);
        body.extend(pair(&[(ACTION_DELAY, 500), (ACTION_CHANCE, 25f32.to_bits())], &[(ACTION_DELAY, -100i32 as u32, 100)]));
        assert_eq!(timing(&body), Timing { delay: 0.5, delay_least: -0.1, delay_most: 0.1, fade: 0.0, chance: 0.25 });
        assert_eq!(timing(&body[..ACTION_PROPS]), Timing::default());
    }

    #[test]
    fn a_blend_has_a_crossfade_per_child() {
        let mut body = le(&[9]);
        body.extend(params(&[]));
        body.extend(le(&[2, 1, 2])); // children
        body.extend(le(&[1, 500])); // one layer
        body.extend(0u16.to_le_bytes()); // no RTPCs of its own
        body.extend(le(&[77]));
        body.push(RTPC_GAME_PARAMETER);
        body.extend(le(&[1, 2, 2, 0, 1f32.to_bits(), 4, 10f32.to_bits(), 0, 4]));
        body.push(0);
        let children = HashMap::from([(9, HashSet::from([1, 2]))]);
        let nodes = parse_nodes(&[(T_LAYER, &body)], &children).unwrap();
        let Kind::Layer { blends } = &nodes[&9].kind else { panic!() };
        assert_eq!((blends.len(), blends[0].child, blends[0].parameter), (1, 2, 77));
        assert_eq!(blends[0].curve.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>(), [(0.0, 1.0), (10.0, 0.0)]);
        body.pop();
        let nodes = parse_nodes(&[(T_LAYER, &body)], &children).unwrap();
        assert_eq!(nodes[&9].kind, Kind::Layer { blends: vec![] });
    }

    #[test]
    fn parameters_are_read_from_their_table() {
        let mut stmg = vec![0xAB; 7];
        stmg.extend(le(&[2]));
        for (id, default, built_in) in [(5, 0.5f32, 0u8), (6, 0.0, BUILT_IN_DISTANCE)] {
            stmg.extend(le(&[id, default.to_bits(), 0, 0, 0]));
            stmg.push(built_in);
        }
        stmg.extend(le(&[0]));
        let read = parameters(&stmg);
        assert_eq!(read[&5], Parameter { default: 0.5, distance: false });
        assert!(read[&6].distance);
        assert!(!parameters(&stmg[..20]).contains_key(&5));
    }

    #[test]
    fn an_attenuation_turns_scaled_volumes_into_gains() {
        let mut body = le(&[3]);
        body.extend([1, 0]);
        let mut slots = [0xFFu8; CURVE_SLOTS];
        slots[SLOT_VOLUME] = 0;
        slots[SLOT_LOWPASS] = 1;
        slots[SLOT_SEND] = 0;
        body.extend(slots);
        body.push(2);
        for (scaling, values) in [(SCALING_DB, [0.0f32, -1.0]), (0, [0.0, 40.0])] {
            body.push(scaling);
            body.extend(2u16.to_le_bytes());
            for (at, value) in [0.0f32, 50.0].into_iter().zip(values) {
                body.extend(le(&[at.to_bits(), value.to_bits(), 4]));
            }
        }
        body.extend([0, 0]);
        let (id, read) = attenuation(&body).unwrap();
        assert_eq!(id, 3);
        assert_eq!(read.volume.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>(), [(0.0, 1.0), (50.0, 0.0)]);
        assert_eq!(read.lowpass[1].value, 40.0);
        assert!(read.highpass.is_empty());
        assert_eq!(read.send, read.volume);
        assert!(attenuation(&body[..body.len() - 3]).is_none());
    }
}

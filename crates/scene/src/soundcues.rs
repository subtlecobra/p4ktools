//! What an event plays, as a tree a player can walk each time it fires: one of several variants, several layers at once,
//! or one sound.  Unlike `sounds` (every media of an event, with names recovered) this keeps how they are chosen, and
//! names nothing: the caller knows the event's name (from `atl`), whose hash is its id.

use std::collections::{HashMap, HashSet};

use p4k::P4k;
use p4k_formats::bnk::{self, fnv1};
use p4k_formats::soundgraph::{self, Attenuation, Kind, Node, Parameter, Point, Shape, Timing, BANK_VERSION};
use rayon::prelude::*;

const BANK_SUFFIX: &str = ".bnk";
const MEDIA_SUFFIX: &str = ".wem";
const MEDIA_FOLDER: &str = "data/sounds/wwise/media/";
const PLAY_ACTION: u16 = 0x0403;
const T_ATTENUATION: u8 = 14;
/// The chunk of `Init.bnk` that holds the game parameters.
const SETTINGS_CHUNK: &str = "STMG";
/// How deep a tree is followed, and how many sounds one cue may hold: more is a loop or a misread.
const MAX_DEPTH: usize = 24;
const MAX_SOUNDS: usize = 256;

#[derive(Debug, Clone, PartialEq)]
pub enum Cue {
    /// One media and how it is to sound.
    Sound(Voice),
    /// One of these each time.
    Pick(Pick),
    /// All of these together.
    All(Vec<Cue>),
}

/// A media with everything above it added up.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Voice {
    pub media: u32,
    /// Goes on until stopped.
    pub looped: bool,
    pub shape: Shape,
    /// The least and most each play adds, at random.
    pub least: Shape,
    pub most: Shape,
    pub attenuation: Option<u32>,
    /// Seconds it takes to come up.
    pub fade: f32,
    /// 0..1: how often it plays at all.
    pub chance: f32,
    /// The crossfades it is under: its gain is that of each, multiplied.
    pub blends: Vec<Blend>,
}

/// What a crossfade goes by.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum By {
    /// The metres from the listener to the source.
    Distance,
    /// A game parameter, at `default` while the game does not set it.
    Parameter { id: u32, default: f32 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Blend {
    pub by: By,
    /// Linear gain by the value of `by`.
    pub curve: Vec<Point>,
    /// A volume curve of an object rather than a crossfade of its layers.  Most of these go by parameters whose value only
    /// the running game knows, and at their defaults many would silence what is heard: apply one only with a known value.
    pub volume: bool,
}

impl Voice {
    /// This with what `node` adds.
    fn under(self, node: &Node) -> Voice {
        Voice {
            shape: self.shape.plus(node.shape),
            least: self.least.plus(node.least),
            most: self.most.plus(node.most),
            looped: self.looped || node.loops == Some(0),
            attenuation: node.attenuation.or(self.attenuation),
            ..self
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    pub of: Vec<Cue>,
    /// One per entry of `of`; empty when all weigh the same.
    pub weights: Vec<i32>,
    /// In turn rather than at random.
    pub sequence: bool,
    /// Never the same twice in a row.
    pub unique: bool,
}

impl Cue {
    /// Every media the cue may play.
    pub fn media(&self, out: &mut Vec<u32>) {
        match self {
            Cue::Sound(voice) => out.push(voice.media),
            Cue::Pick(pick) => pick.of.iter().for_each(|c| c.media(out)),
            Cue::All(of) => of.iter().for_each(|c| c.media(out)),
        }
    }

    /// The attenuation objects the cue names.
    pub fn attenuations(&self, out: &mut Vec<u32>) {
        match self {
            Cue::Sound(voice) => out.extend(voice.attenuation.filter(|a| !out.contains(a))),
            Cue::Pick(pick) => pick.of.iter().for_each(|c| c.attenuations(out)),
            Cue::All(of) => of.iter().for_each(|c| c.attenuations(out)),
        }
    }

    fn joined(mut of: Vec<Cue>) -> Option<Cue> {
        match of.len() {
            0 => None,
            1 => of.pop(),
            _ => Some(Cue::All(of)),
        }
    }
}

/// Where the bytes of a media are.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Place {
    /// A file of its own: the archive entry.
    File(usize),
    /// Inside a bank: (bank, offset, size).
    Bank(u32, usize, usize),
}

#[derive(Debug, Default)]
pub struct CueIndex {
    /// event id -> the objects its play actions start, and when
    events: HashMap<u32, Vec<(u32, Timing)>>,
    attenuations: HashMap<u32, Attenuation>,
    nodes: HashMap<u32, Node>,
    children: HashMap<u32, Vec<u32>>,
    /// child -> parent: what a node inherits comes from above
    parents: HashMap<u32, u32>,
    banks: Vec<String>,
    parameters: HashMap<u32, Parameter>,
    media: HashMap<u32, Place>,
}

/// What one bank adds, read apart so that banks can be read side by side.
struct Read {
    events: Vec<(u32, Vec<u32>)>,
    actions: Vec<(u32, (u16, u32))>,
    timings: HashMap<u32, Timing>,
    attenuations: Vec<(u32, Attenuation)>,
    parents: Vec<(u32, u32)>,
    nodes: HashMap<u32, Node>,
    embedded: Vec<(u32, usize, usize)>,
    parameters: HashMap<u32, Parameter>,
}

fn read_bank(data: &[u8]) -> Option<Read> {
    let bank = bnk::parse_bank(data).ok()?;
    let chunk = bnk::chunks(data).get(SETTINGS_CHUNK).and_then(|&(at, size)| data.get(at..at.checked_add(size)?));
    let parameters = chunk.map(soundgraph::parameters).unwrap_or_default();
    let parents: Vec<(u32, u32)> = bank.parents.iter().map(|(&c, &p)| (c, p)).filter(|p| p.1 != 0).collect();
    let mut children: HashMap<u32, HashSet<u32>> = HashMap::new();
    for &(child, parent) in &parents {
        children.entry(parent).or_default().insert(child);
    }
    let (mut nodes, mut timings, mut attenuations) = (HashMap::new(), HashMap::new(), Vec::new());
    if bank.version == BANK_VERSION {
        let objects = bnk::objects(data).ok()?;
        nodes = soundgraph::parse_nodes(&objects, &children).ok()?;
        for (ty, body) in objects {
            match ty {
                bnk::T_ACTION => {
                    let Some(id) = body.get(..4).and_then(|b| b.try_into().ok()) else {
                        continue;
                    };
                    timings.insert(u32::from_le_bytes(id), soundgraph::timing(body));
                }
                T_ATTENUATION => attenuations.extend(soundgraph::attenuation(body)),
                _ => {}
            }
        }
    }
    Some(Read {
        events: bank.events.into_iter().collect(),
        parameters,
        actions: bank.actions.into_iter().collect(),
        timings,
        attenuations,
        parents,
        nodes,
        embedded: bank.media.into_iter().map(|(id, (at, size))| (id, at, size)).collect(),
    })
}

/// The id of a media file's name, `…/media/english(us)/123.wem`.
fn media_of(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase().replace('\\', "/");
    if !lower.starts_with(MEDIA_FOLDER) {
        return None;
    }
    lower.rsplit('/').next()?.strip_suffix(MEDIA_SUFFIX)?.parse().ok()
}

impl CueIndex {
    /// Reads every bank of the archive.  A bank that cannot be read is left out.
    pub fn build(p4k: &P4k) -> CueIndex {
        let mut out = CueIndex::default();
        for (i, entry) in p4k.entries.iter().enumerate() {
            if let Some(id) = media_of(&entry.name) {
                out.media.insert(id, Place::File(i));
            }
        }
        let names: Vec<&str> = p4k.entries.iter().map(|e| &*e.name).filter(|n| n.to_ascii_lowercase().ends_with(BANK_SUFFIX)).collect();
        let read: Vec<(&str, Option<Read>)> = names.par_iter().map(|&n| (n, p4k.get(n).and_then(|e| p4k.read(e).ok()).and_then(|d| read_bank(&d)))).collect();
        for (name, bank) in read {
            if let Some(bank) = bank {
                out.add(name, bank);
            }
        }
        out
    }

    /// One bank from its bytes: what `build` does for each.
    pub fn add_bank(&mut self, name: &str, data: &[u8]) -> bool {
        read_bank(data).map(|b| self.add(name, b)).is_some()
    }

    fn add(&mut self, name: &str, bank: Read) {
        let index = self.banks.len() as u32;
        self.banks.push(name.to_string());
        let actions: HashMap<u32, (u16, u32)> = bank.actions.into_iter().collect();
        self.attenuations.extend(bank.attenuations);
        self.parameters.extend(bank.parameters);
        for (event, acts) in bank.events {
            let targets = acts
                .iter()
                .filter_map(|a| {
                    let &(kind, target) = actions.get(a)?;
                    (kind == PLAY_ACTION).then(|| (target, bank.timings.get(a).copied().unwrap_or_default()))
                })
                .collect::<Vec<_>>();
            if !targets.is_empty() {
                self.events.insert(event, targets);
            }
        }
        for (child, parent) in bank.parents {
            self.parents.insert(child, parent);
            let of = self.children.entry(parent).or_default();
            if !of.contains(&child) {
                of.push(child);
            }
        }
        self.nodes.extend(bank.nodes);
        for (id, at, size) in bank.embedded {
            // a file of its own holds all of it, a bank may hold only the start
            self.media.entry(id).or_insert(Place::Bank(index, at, size));
        }
    }

    pub fn events(&self) -> usize {
        self.events.len()
    }

    pub fn attenuation(&self, id: u32) -> Option<&Attenuation> {
        self.attenuations.get(&id)
    }

    /// What `event` plays when the game's switches are as `switches` say (`(group, value)` names; a group not named
    /// plays its default).  None for an event no bank has or that plays no media.
    pub fn resolve(&self, event: &str, switches: &[(&str, &str)]) -> Option<Cue> {
        let chosen: HashMap<u32, u32> = switches.iter().map(|(g, v)| (fnv1(g), fnv1(v))).collect();
        let mut left = MAX_SOUNDS;
        let targets = self.events.get(&fnv1(event))?;
        let of = targets
            .iter()
            .filter_map(|&(target, timing)| {
                // what the action says holds for all it starts
                let above = Voice {
                    shape: Shape { delay: timing.delay, ..Shape::default() },
                    least: Shape { delay: timing.delay_least, ..Shape::default() },
                    most: Shape { delay: timing.delay_most, ..Shape::default() },
                    fade: timing.fade,
                    chance: timing.chance,
                    ..Voice::default()
                };
                self.walk(target, &chosen, &self.inherited(target, above), 0, &mut left)
            })
            .collect();
        Cue::joined(of)
    }

    /// `voice` with what the objects above `id` pass down to it: they may be in other banks.
    fn inherited(&self, id: u32, voice: Voice) -> Voice {
        let parents = std::iter::successors(self.parents.get(&id), |&p| self.parents.get(p)).take(MAX_DEPTH);
        // from the top down, so that the nearest attenuation is the one kept
        parents.filter_map(|p| self.nodes.get(p)).collect::<Vec<_>>().iter().rev().fold(voice, |above, node| self.under(above, node))
    }

    fn by(&self, id: u32) -> By {
        match self.parameters.get(&id) {
            Some(p) if p.distance => By::Distance,
            found => By::Parameter { id, default: found.map_or(0.0, |p| p.default) },
        }
    }

    /// `voice` with what `node` adds, the volumes game parameters give it among them.
    fn under(&self, voice: Voice, node: &Node) -> Voice {
        let mut out = voice.under(node);
        // a parameter the settings do not hold is a misread; a curve flat at unity changes nothing
        let turns = node.volumes.iter().filter(|v| self.parameters.contains_key(&v.parameter) && v.curve.iter().any(|p| p.value != 1.0));
        out.blends.extend(turns.map(|v| Blend { by: self.by(v.parameter), curve: v.curve.clone(), volume: true }));
        out
    }

    fn walk(&self, id: u32, chosen: &HashMap<u32, u32>, above: &Voice, depth: usize, left: &mut usize) -> Option<Cue> {
        if depth > MAX_DEPTH || *left == 0 {
            return None;
        }
        let node: &Node = self.nodes.get(&id)?;
        let here = self.under(above.clone(), node);
        let children = self.children.get(&id).map_or(&[][..], Vec::as_slice);
        let each = |ids: &[u32], left: &mut usize| -> Vec<Cue> { ids.iter().filter_map(|&c| self.walk(c, chosen, &here, depth + 1, left)).collect() };
        match &node.kind {
            Kind::Sound { media, .. } => {
                let media = media.filter(|m| self.media.contains_key(m))?;
                *left -= 1;
                Some(Cue::Sound(Voice { media, ..here.clone() }))
            }
            Kind::Random { weights, sequence, unique } => {
                // the playlist's order, which is the sequence's
                let ids: Vec<u32> = if weights.is_empty() { children.to_vec() } else { weights.iter().map(|w| w.0).collect() };
                let (mut of, mut weighed) = (Vec::new(), Vec::new());
                for (i, &child) in ids.iter().enumerate() {
                    if let Some(cue) = self.walk(child, chosen, &here, depth + 1, left) {
                        of.push(cue);
                        weighed.extend(weights.get(i).map(|w| w.1));
                    }
                }
                if weighed.windows(2).all(|w| w[0] == w[1]) {
                    weighed.clear();
                }
                match of.len() {
                    0 => None,
                    1 => of.pop(),
                    _ => Some(Cue::Pick(Pick { of, weights: weighed, sequence: *sequence, unique: *unique })),
                }
            }
            Kind::Mixer => Cue::joined(each(children, left)),
            Kind::Layer { blends } => {
                let of = children
                    .iter()
                    .filter_map(|&child| {
                        let mut faded = here.clone();
                        faded.blends.extend(blends.iter().filter(|b| b.child == child).map(|b| Blend { by: self.by(b.parameter), curve: b.curve.clone(), volume: false }));
                        self.walk(child, chosen, &faded, depth + 1, left)
                    })
                    .collect();
                Cue::joined(of)
            }
            Kind::Switch { group, default, values } => {
                let of = |value: u32| values.iter().find(|v| v.0 == value).map(|v| v.1.as_slice());
                let ids = chosen.get(group).and_then(|&v| of(v)).or_else(|| of(*default))?;
                Cue::joined(each(ids, left))
            }
        }
    }

    /// The Wwise stream of a media.
    pub fn wem(&self, p4k: &P4k, media: u32) -> Option<Vec<u8>> {
        match *self.media.get(&media)? {
            Place::File(i) => p4k.read(p4k.entries.get(i)?).ok(),
            Place::Bank(bank, at, size) => {
                let data = p4k.read(p4k.get(self.banks.get(bank as usize)?)?).ok()?;
                data.get(at..at.checked_add(size)?).map(<[u8]>::to_vec)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLUGIN_VORBIS: u32 = 0x0004_0001;
    const PARAMS_AT_SOUND: usize = 22;

    fn le(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn params(parent: u32, volume: f32) -> Vec<u8> {
        let mut b = vec![0, 0, 0, 0, 0, 0, 0, 0];
        b.extend(parent.to_le_bytes());
        b.push(0);
        b.push(1);
        b.push(0); // the volume property
        b.extend(volume.to_le_bytes());
        b.push(0); // no ranged ones
        b
    }

    fn object(ty: u8, body: Vec<u8>) -> Vec<u8> {
        let mut out = vec![ty];
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(body);
        out
    }

    fn sound(id: u32, parent: u32, media: u32, volume: f32) -> Vec<u8> {
        let mut b = le(&[id, PLUGIN_VORBIS]);
        b.push(0);
        b.extend(media.to_le_bytes());
        b.resize(PARAMS_AT_SOUND, 0);
        b.extend(params(parent, volume));
        object(bnk::T_SOUND, b)
    }

    fn container(ty: u8, id: u32, parent: u32, volume: f32) -> Vec<u8> {
        let mut b = le(&[id]);
        b.extend(params(parent, volume));
        object(ty, b)
    }

    fn event(name: &str, target: u32) -> [Vec<u8>; 2] {
        let mut action = le(&[77]);
        action.extend(PLAY_ACTION.to_le_bytes());
        action.extend(target.to_le_bytes());
        let mut ev = le(&[fnv1(name)]);
        ev.push(1);
        ev.extend(le(&[77]));
        [object(bnk::T_ACTION, action), object(bnk::T_EVENT, ev)]
    }

    fn chunk(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = tag.to_vec();
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(body);
        out
    }

    fn bank(media: &[u32], objects: Vec<Vec<u8>>) -> Vec<u8> {
        let mut out = chunk(b"BKHD", &le(&[BANK_VERSION, 1]));
        let didx: Vec<u8> = media.iter().enumerate().flat_map(|(i, &m)| le(&[m, i as u32, 1])).collect();
        out.extend(chunk(b"DIDX", &didx));
        out.extend(chunk(b"DATA", &vec![0; media.len()]));
        let mut hirc = le(&[objects.len() as u32]);
        hirc.extend(objects.concat());
        out.extend(chunk(b"HIRC", &hirc));
        out
    }

    /// A layer of two random containers: two variants in the first, one in the second.
    fn index() -> CueIndex {
        let [action, ev] = event("Play_Made_Up", 1);
        let objects = vec![
            container(bnk::T_LAYER, 1, 0, -2.0),
            container(bnk::T_RANSEQ, 2, 1, -1.0),
            container(bnk::T_RANSEQ, 3, 1, 0.0),
            sound(4, 2, 40, 0.0),
            sound(5, 2, 50, -3.0),
            sound(6, 3, 60, 0.0),
            sound(7, 3, 70, 0.0), // its media is nowhere
            action,
            ev,
        ];
        let mut index = CueIndex::default();
        assert!(index.add_bank("made.bnk", &bank(&[40, 50, 60], objects)));
        index
    }

    #[test]
    fn an_event_becomes_layers_of_variants_with_their_volumes() {
        let cue = index().resolve("Play_Made_Up", &[]).unwrap();
        let sound = |media, volume| Cue::Sound(Voice { media, shape: Shape { volume, ..Shape::default() }, chance: 1.0, ..Voice::default() });
        let pick = Pick { of: vec![sound(40, -3.0), sound(50, -6.0)], weights: vec![], sequence: false, unique: false };
        assert_eq!(cue, Cue::All(vec![Cue::Pick(pick), sound(60, -2.0)]));
        let mut media = Vec::new();
        cue.media(&mut media);
        assert_eq!(media, [40, 50, 60]);
    }

    #[test]
    fn a_target_inherits_from_what_is_above_it() {
        let [action, ev] = event("Play_Under", 2);
        let objects = vec![container(bnk::T_MIXER, 1, 0, -4.0), container(bnk::T_RANSEQ, 2, 1, -1.0), sound(3, 2, 30, 0.0), action, ev];
        let mut index = CueIndex::default();
        assert!(index.add_bank("made.bnk", &bank(&[30], objects)));
        let Some(Cue::Sound(voice)) = index.resolve("Play_Under", &[]) else { panic!() };
        assert_eq!((voice.media, voice.shape.volume), (30, -5.0));
    }

    #[test]
    fn an_unknown_event_and_a_broken_bank_give_nothing() {
        assert_eq!(index().resolve("Play_Not_There", &[]), None);
        let mut empty = CueIndex::default();
        empty.add_bank("cut.bnk", &bank(&[], vec![])[..10]);
        assert_eq!((empty.events(), empty.resolve("Play_Made_Up", &[])), (0, None));
    }

    #[test]
    fn only_media_files_of_the_media_folder_count() {
        assert_eq!(media_of("Data/Sounds/wwise/Media/123.wem"), Some(123));
        assert_eq!(media_of("Data\\Sounds\\wwise\\Media\\english(us)\\7.wem"), Some(7));
        assert_eq!(media_of("Data/Sounds/wwise/Media/name.wem"), None);
        assert_eq!(media_of("Data/Other/123.wem"), None);
    }
}

//! What an event plays, as a tree a player can walk each time it fires: one of several variants, several layers at once,
//! or one sound.  Unlike `sounds` (every media of an event, with names recovered) this keeps how they are chosen, and
//! names nothing: the caller knows the event's name (from `atl`), whose hash is its id.

use std::collections::{HashMap, HashSet};

use p4k::P4k;
use p4k_formats::bnk::{self, fnv1};
use p4k_formats::soundgraph::{self, Kind, Node, BANK_VERSION};
use rayon::prelude::*;

const BANK_SUFFIX: &str = ".bnk";
const MEDIA_SUFFIX: &str = ".wem";
const MEDIA_FOLDER: &str = "data/sounds/wwise/media/";
const PLAY_ACTION: u16 = 0x0403;
/// How deep a tree is followed, and how many sounds one cue may hold: more is a loop or a misread.
const MAX_DEPTH: usize = 24;
const MAX_SOUNDS: usize = 256;

#[derive(Debug, Clone, PartialEq)]
pub enum Cue {
    /// One media, its volume (dB, every node above it added) and whether it goes on until stopped.
    Sound { media: u32, db: f32, looped: bool },
    /// One of these each time.
    Pick(Vec<Cue>),
    /// All of these together.
    All(Vec<Cue>),
}

impl Cue {
    /// Every media the cue may play.
    pub fn media(&self, out: &mut Vec<u32>) {
        match self {
            Cue::Sound { media, .. } => out.push(*media),
            Cue::Pick(of) | Cue::All(of) => of.iter().for_each(|c| c.media(out)),
        }
    }

    fn joined(mut of: Vec<Cue>, make: fn(Vec<Cue>) -> Cue) -> Option<Cue> {
        match of.len() {
            0 => None,
            1 => of.pop(),
            _ => Some(make(of)),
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
    /// event id -> the objects its play actions start
    events: HashMap<u32, Vec<u32>>,
    nodes: HashMap<u32, Node>,
    children: HashMap<u32, Vec<u32>>,
    banks: Vec<String>,
    media: HashMap<u32, Place>,
}

/// What one bank adds, read apart so that banks can be read side by side.
struct Read {
    events: Vec<(u32, Vec<u32>)>,
    actions: Vec<(u32, (u16, u32))>,
    parents: Vec<(u32, u32)>,
    nodes: HashMap<u32, Node>,
    embedded: Vec<(u32, usize, usize)>,
}

fn read_bank(data: &[u8]) -> Option<Read> {
    let bank = bnk::parse_bank(data).ok()?;
    let parents: Vec<(u32, u32)> = bank.parents.iter().map(|(&c, &p)| (c, p)).filter(|p| p.1 != 0).collect();
    let mut children: HashMap<u32, HashSet<u32>> = HashMap::new();
    for &(child, parent) in &parents {
        children.entry(parent).or_default().insert(child);
    }
    let nodes = match bank.version {
        BANK_VERSION => soundgraph::parse_nodes(&bnk::objects(data).ok()?, &children).ok()?,
        _ => HashMap::new(),
    };
    Some(Read {
        events: bank.events.into_iter().collect(),
        actions: bank.actions.into_iter().collect(),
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
        let read: Vec<(&str, Option<Read>)> =
            names.par_iter().map(|&n| (n, p4k.get(n).and_then(|e| p4k.read(e).ok()).and_then(|d| read_bank(&d)))).collect();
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
        for (event, acts) in bank.events {
            let targets = acts.iter().filter_map(|a| actions.get(a)).filter(|a| a.0 == PLAY_ACTION).map(|a| a.1).collect::<Vec<_>>();
            if !targets.is_empty() {
                self.events.insert(event, targets);
            }
        }
        for (child, parent) in bank.parents {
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

    /// What `event` plays when the game's switches are as `switches` say (`(group, value)` names; a group not named
    /// plays its default).  None for an event no bank has or that plays no media.
    pub fn resolve(&self, event: &str, switches: &[(&str, &str)]) -> Option<Cue> {
        let chosen: HashMap<u32, u32> = switches.iter().map(|(g, v)| (fnv1(g), fnv1(v))).collect();
        let mut left = MAX_SOUNDS;
        let targets = self.events.get(&fnv1(event))?;
        let of = targets.iter().filter_map(|&t| self.walk(t, &chosen, 0.0, false, 0, &mut left)).collect();
        Cue::joined(of, Cue::All)
    }

    fn walk(&self, id: u32, chosen: &HashMap<u32, u32>, db: f32, looped: bool, depth: usize, left: &mut usize) -> Option<Cue> {
        if depth > MAX_DEPTH || *left == 0 {
            return None;
        }
        let node = self.nodes.get(&id)?;
        let db = db + node.volume_db;
        let looped = looped || node.loops == Some(0);
        let children = || self.children.get(&id).map_or(&[][..], Vec::as_slice);
        let each = |ids: &[u32], left: &mut usize| -> Vec<Cue> {
            ids.iter().filter_map(|&c| self.walk(c, chosen, db, looped, depth + 1, left)).collect()
        };
        match &node.kind {
            Kind::Sound { media, .. } => {
                let media = media.filter(|m| self.media.contains_key(m))?;
                *left -= 1;
                Some(Cue::Sound { media, db, looped })
            }
            Kind::Random => Cue::joined(each(children(), left), Cue::Pick),
            Kind::Layer | Kind::Mixer => Cue::joined(each(children(), left), Cue::All),
            Kind::Switch { group, default, values } => {
                let of = |value: u32| values.iter().find(|v| v.0 == value).map(|v| v.1.as_slice());
                let ids = chosen.get(group).and_then(|&v| of(v)).or_else(|| of(*default))?;
                Cue::joined(each(ids, left), Cue::All)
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
        let sound = |media, db| Cue::Sound { media, db, looped: false };
        assert_eq!(cue, Cue::All(vec![Cue::Pick(vec![sound(40, -3.0), sound(50, -6.0)]), sound(60, -2.0)]));
        let mut media = Vec::new();
        cue.media(&mut media);
        assert_eq!(media, [40, 50, 60]);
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

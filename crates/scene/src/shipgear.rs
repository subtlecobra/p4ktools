//! The landing gear of a ship as a rig: the meshes at their bind pose and, for samples of the extend animation from retracted to extended, one
//! matrix per bone, so the page draws either end pose or any moment between them.
//!
//! * CONFIRMED on the archive (Cutlass): the gear are `.cdf` models (a `.chr` skeleton and one `CA_SKIN` part each) hung on the hull's
//!   `hardpoint_Landing_Gear_*` helpers (`Ships::gear_pieces`); the `.chrparams` next to the `.chr` names the clip `landing_gear_extend` (a `.caf` in a `.dba`).  The
//!   mannequin database plays Deploy as that clip and Retract as the same clip at speed -1, so the first frame is the retracted pose and the
//!   last one the extended pose.
//! * CONFIRMED on the archive (Starlifter, Perseus, Aurora Mk2, Paladin, 132 files): the gear of most other classes are `.cga` models, a tree of
//!   named nodes with no skeleton.  The `.chrparams` next to the `.cga` names the same extend clip, and its tracks are keyed by the CRC32 of a NODE
//!   name: a node with a track moves with it (parent-relative), the others keep the stored matrix (`pose_cga`).
//! * Skinning is the character's (`heldskin.rs`): the mesh is in the bind pose of the `.chr`; a `.skin` bone maps to the `.chr` bone of the
//!   same name CRC32 (the nearest known ancestor otherwise); a bone without a track keeps its rest pose.
//! * INFERRED: the mesh of an item is authored on the helper's frame, so the item matrix of the loadout places it on the hull (as for every other
//!   loadout item).

use std::collections::HashMap;
use std::sync::Arc;

use base64::Engine;
use p4k::P4k;
use p4k_formats::skeleton::{self, Bone, Q, V};
use p4k_formats::socpak::compose;
use p4k_formats::{cdf, dba, ivo};

use crate::builder::GeoSource;
use crate::heldskin::{local_pose, top4};
use crate::interact::{inv34, local_matrix, mat_to_quat, Catalog};
use crate::itemmaterials::ItemMaterials;
use crate::weaponmodel::{
    cgf_model_nodes, model_json, move_part, skin_own_material, skin_parts, strip_mtl, MPart, Mat,
    Scene, ScenePart, Slot,
};
use serde_json::{json, Value};

/// The animation the engine plays to put the gear down (ADB `Landing_Gear` Deploy; Retract is the same clip backwards).  CONFIRMED on the
/// archive: the `.chrparams` names it `landing_gear_extend` (Cutlass), `landing_gear_deploy` (Hornet, Zeus, Idris, Talon) or
/// `<maker>_<ship>_landinggear_extend` (Prospector): the name of the animation holds one of these words, and the compress one is another.
pub const EXTEND_WORDS: [&str; 2] = ["extend", "deploy"];
const COMPRESS_WORD: &str = "compress";
const CGA_EXT: &str = ".cga";
/// Slot source of the gear parts: their material is the one the files name (no per-attachment look).
const SLOT_SOURCE: &str = "body";

/// Samples of the movement after the first: sample 0 is the retracted pose (the clip's first frame), sample `GEAR_STEPS` the extended one
/// (its last).  The page interpolates between two samples, which over a thirtieth of the movement turns a bone by very little.
pub const GEAR_STEPS: usize = 30;
/// Most bones of one ship's gear: a vertex names its bones in a byte.
const MAX_BONES: usize = 256;
const FULL_WEIGHT: [u8; 4] = [255, 0, 0, 0];
const IDENTITY: Mat = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
/// Every vertex goes to the origin: what has no retracted pose is not seen before it is out.
const HIDDEN: Mat = [0.0; 12];

/// The bones of one scene part, four per vertex: indices and weights (the weights of a vertex add to 255).
#[derive(Debug, Clone, Default)]
pub struct PartSkin {
    pub bi: Vec<u8>,
    pub bw: Vec<u8>,
}

/// The gear of one ship, ready to move.
#[derive(Debug, Clone, Default)]
pub struct GearRig {
    /// The meshes at their bind pose, in the hull's space.
    pub scene: Scene,
    /// Parallel to `scene.parts`.
    pub skins: Vec<PartSkin>,
    pub bones: usize,
    /// `GEAR_STEPS + 1` samples, retracted first: one matrix per bone, in the hull's space.
    pub samples: Vec<Vec<Mat>>,
    /// How long the longest extend clip of the ship's gear takes (0 when no piece has a clip).
    pub seconds: f64,
}

fn read(p4k: &P4k, path: &str, ext: &str) -> Result<Vec<u8>, String> {
    let ent = p4k
        .find_path(path, ext)
        .ok_or_else(|| format!("not in the archive: {}", path))?;
    p4k.read(ent).map_err(|e| e.to_string())
}

/// The extend clip of the model `model_path` (a `.chr` skeleton or a `.cga`): its `.chrparams` (same stem) names the clip, found in a `.dba` it
/// lists or as a stand-alone `.caf` in its folder (the Spirit's and the Hammerhead's are `.caf` files).
fn extend_clip(
    p4k: &P4k,
    items: &ItemMaterials,
    model_path: &str,
) -> Result<Arc<dba::Clip>, String> {
    let stem = &model_path[..model_path.rfind('.').unwrap_or(model_path.len())];
    let info = dba::parse_chrparams(&read(p4k, &format!("{}.chrparams", stem), ".chrparams")?)
        .map_err(|e| e.to_string())?;
    let mut dbas = vec![];
    for t in &info.tracks {
        if let Ok(d) =
            read(p4k, t, ".dba").and_then(|b| dba::parse_dba(&b).map_err(|e| e.to_string()))
        {
            dbas.push(Arc::new(d));
        }
    }
    let names = extend_names(&info);
    names
        .iter()
        .find_map(|name| {
            dba::clip_for(&info, &dbas, name).or_else(|| stand_alone_clip(p4k, &info, name))
        })
        .or_else(|| {
            names
                .iter()
                .find_map(|name| clip_elsewhere(p4k, items, model_path, name))
        })
        .ok_or_else(|| format!("no {} clip for {}", EXTEND_WORDS.join(" or "), model_path))
}

/// The clip `anim` of the model found by the archive-wide clip index, for a ship whose `.chrparams` names a folder or database that does not
/// hold it (Nomad, Spirit A1, Ironclad, Basher, Apollo): the clip of that file name in ANY animation database, chosen by the bones it moves
/// and the words its folder shares with the model's path (`Catalog::clip_named`).
fn clip_elsewhere(
    p4k: &P4k,
    items: &ItemMaterials,
    model_path: &str,
    anim: &str,
) -> Option<Arc<dba::Clip>> {
    Catalog::new(items, p4k).clip_named(&GeoSource::new(p4k), model_path, anim, "")
}

/// The clip `anim` of a `.chrparams` that is a `.caf` file of its own (in the folder the file names).
fn stand_alone_clip(p4k: &P4k, info: &dba::ChrParams, anim: &str) -> Option<Arc<dba::Clip>> {
    let f = info.anim(anim).filter(|f| !f.is_empty())?;
    let full = if f.contains('/') {
        f.to_string()
    } else {
        format!("{}/{}", info.path.trim_end_matches('/'), f)
    };
    let bytes = read(p4k, &full, ".caf").ok()?;
    dba::parse_caf(&bytes, &full).ok().map(Arc::new)
}

/// The animation names of a `.chrparams` that put the gear down.
fn extend_names(info: &dba::ChrParams) -> Vec<&str> {
    info.anims
        .iter()
        .map(|(k, _)| k.as_str())
        .filter(|k| !k.contains(COMPRESS_WORD) && EXTEND_WORDS.iter().any(|w| k.contains(w)))
        .collect()
}

fn pairs(v: &[[f32; 7]]) -> Vec<(Q, V)> {
    v.iter()
        .map(|x| {
            (
                [x[0] as f64, x[1] as f64, x[2] as f64, x[3] as f64],
                [x[4] as f64, x[5] as f64, x[6] as f64],
            )
        })
        .collect()
}

/// Maps each bone of the `.skin` to a bone of the `.chr` (same CRC32, else the nearest known ancestor, else the root).
fn bone_map(full: &[Bone], part: &[Bone]) -> Vec<usize> {
    let by_crc: HashMap<u32, usize> = full.iter().enumerate().map(|(i, b)| (b.crc, i)).collect();
    (0..part.len())
        .map(|i| {
            let mut j = i as i64;
            while j >= 0 && !by_crc.contains_key(&part[j as usize].crc) {
                j = part[j as usize].parent as i64;
            }
            if j >= 0 {
                by_crc[&part[j as usize].crc]
            } else {
                0
            }
        })
        .collect()
}

/// `move_part`, and the normals turned too when the part has no tangents (`move_part` turns them with the tangent frame only).
pub(crate) fn move_part_with_normals(part: &MPart, m: &Mat) -> MPart {
    let mut out = move_part(part, m);
    if part.tan.is_empty() && !part.nrm.is_empty() {
        out.nrm = part
            .nrm
            .iter()
            .map(|n| {
                let v = [
                    m[0] * n[0] + m[1] * n[1] + m[2] * n[2],
                    m[4] * n[0] + m[5] * n[1] + m[6] * n[2],
                    m[8] * n[0] + m[9] * n[1] + m[10] * n[2],
                ];
                let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                if len > 0.0 {
                    [v[0] / len, v[1] / len, v[2] / len]
                } else {
                    *n
                }
            })
            .collect();
    }
    out
}

/// One gear model file, read and not yet sampled.
struct Piece {
    /// The parts at the bind pose, in the model's space, with their skins in the piece's own bone numbers.
    parts: Vec<(MPart, PartSkin)>,
    motion: Motion,
}

/// What moves the bones of a piece.
enum Motion {
    /// A `.cdf`: a skeleton; `used` are the bones of the `.chr` the vertices name, in the piece's bone order.
    Bones {
        bones: Vec<Bone>,
        used: Vec<usize>,
        clip: Arc<dba::Clip>,
    },
    /// A `.cga`: one bone per node.
    Nodes {
        nodes: Vec<ivo::Node>,
        clip: Arc<dba::Clip>,
    },
    /// One bone that stands still: seen only once extended.
    Still,
}

impl Motion {
    fn seconds(&self) -> f64 {
        match self {
            Motion::Bones { clip, .. } | Motion::Nodes { clip, .. } => clip.seconds,
            Motion::Still => 0.0,
        }
    }

    /// The skinning matrix of every bone of the piece, in the model's space, at the share `at` (0 retracted .. 1 extended) of its clip.
    fn matrices(&self, at: f64) -> Vec<Mat> {
        match self {
            Motion::Bones { bones, used, clip } => {
                let local = pairs(&local_pose(bones, clip, at * clip.frames as f64));
                let world = skeleton::world_poses(bones, &local);
                let bind: Vec<(Q, V)> = bones.iter().map(|b| (b.aq, b.ap)).collect();
                let skin = skeleton::skin_matrices(&world, &bind);
                used.iter()
                    .map(|&i| local_matrix(skin[i].0, skin[i].1))
                    .collect()
            }
            Motion::Nodes { nodes, clip } => {
                let rest = node_worlds(nodes, None, 0.0);
                let posed = node_worlds(nodes, Some(clip), at * clip.frames as f64);
                posed
                    .iter()
                    .zip(rest.iter())
                    .map(|(p, r)| compose(p, &inv34(r)))
                    .collect()
            }
            Motion::Still => vec![if at < 1.0 { HIDDEN } else { IDENTITY }],
        }
    }
}

/// A skin that hangs every one of `n` vertices on `bone`.
pub(crate) fn rigid(bone: u8, n: usize) -> PartSkin {
    PartSkin {
        bi: [bone, 0, 0, 0].repeat(n),
        bw: FULL_WEIGHT.repeat(n),
    }
}

/// Where a port of a skinned model is once the model's extend animation has run: `port` (in the model's space, at the bind pose) moved
/// as the bone nearest to it moves.  For the cargo arms of the Hull C, whose cargo grid hangs on a bone that swings out from along the
/// hull to across it when the arm deploys (CONFIRMED on the archive).  `None` for a model that has no such animation.
pub fn extended_port(p4k: &P4k, items: &ItemMaterials, cdf_path: &str, port: &Mat) -> Option<Mat> {
    let c = cdf::parse_cdf(&read(p4k, cdf_path, ".cdf").ok()?).ok()?;
    let bones = skeleton::parse_bones(&read(p4k, &c.model, ".chr").ok()?).ok()?;
    let clip = extend_clip(p4k, items, &c.model).ok()?;
    let motion = Motion::Bones {
        used: (0..bones.len()).collect(),
        bones,
        clip,
    };
    let Motion::Bones { bones, .. } = &motion else {
        return None;
    };
    let at = nearest_bone(bones, [port[3], port[7], port[11]])?;
    Some(compose(motion.matrices(1.0).get(at)?, port))
}

/// The bone whose bind position is nearest to `at`.
fn nearest_bone(bones: &[Bone], at: [f64; 3]) -> Option<usize> {
    let far = |b: &Bone| (0..3).map(|i| (b.ap[i] - at[i]).powi(2)).sum::<f64>();
    (0..bones.len()).min_by(|&a, &b| far(&bones[a]).total_cmp(&far(&bones[b])))
}

/// The skinned parts of a `.cdf` at the bind pose of its `.chr`.
fn skinned_piece(p4k: &P4k, items: &ItemMaterials, cdf_path: &str) -> Result<Piece, String> {
    let c = cdf::parse_cdf(&read(p4k, cdf_path, ".cdf")?).map_err(|e| e.to_string())?;
    let bones = skeleton::parse_bones(&read(p4k, &c.model, ".chr")?).map_err(|e| e.to_string())?;
    let clip = extend_clip(p4k, items, &c.model)?;
    let mut used: Vec<usize> = vec![];
    let mut parts = vec![];
    for a in c
        .attachments
        .iter()
        .filter(|a| a.atype == "CA_SKIN" && !a.binding.is_empty())
    {
        let skin_bytes = read(p4k, &a.binding, ".skin")?;
        let part_bones = skeleton::parse_bones(&skin_bytes).map_err(|e| e.to_string())?;
        let map = bone_map(&bones, &part_bones);
        let stem = &a.binding[..a.binding.rfind('.').unwrap_or(a.binding.len())];
        let skinm = read(p4k, &format!("{}.skinm", stem), ".skinm")?;
        let meshes = ivo::parse_cgfm(&skinm).map_err(|e| e.to_string())?;
        let mesh = meshes.first().ok_or("no mesh")?;
        let (idx, wts) = skeleton::mesh_skin(mesh).map_err(|e| e.to_string())?;
        let pick = [a.material.as_str(), c.material.as_str()]
            .into_iter()
            .find(|m| !m.is_empty())
            .unwrap_or("");
        let mut mtl = strip_mtl(&pick.replace('\\', "/"));
        if mtl.is_empty() {
            mtl = skin_own_material(p4k, items, &a.binding);
        }
        for p in skin_parts(p4k, &a.binding, &mtl) {
            let mut skin = PartSkin::default();
            for &s in &p.src {
                // a vertex without weights follows the root bone of the skeleton
                let (full, weights) = match (idx.get(s as usize), wts.get(s as usize)) {
                    (Some(i), Some(w)) => {
                        let (local, weights) = top4(i, w, &map);
                        (local.map(usize::from), weights)
                    }
                    _ => ([0; 4], FULL_WEIGHT),
                };
                for (bone, weight) in full.into_iter().zip(weights) {
                    let at = match used.iter().position(|u| *u == bone) {
                        Some(at) => at,
                        None if weight == 0 => 0,
                        None => {
                            used.push(bone);
                            used.len() - 1
                        }
                    };
                    skin.bi
                        .push(u8::try_from(at).map_err(|_| "too many bones")?);
                    skin.bw.push(weight);
                }
            }
            parts.push((p, skin));
        }
    }
    Ok(Piece {
        parts,
        motion: Motion::Bones { bones, used, clip },
    })
}

/// The world matrix of every node of a `.cga` with the clip's tracks applied at `frame`: a node with a track takes the track's rotation and
/// position (parent-relative, the stored ones where the track has none), every other node its stored local matrix.  `clip = None` is the rest pose.
fn node_worlds(nodes: &[ivo::Node], clip: Option<&dba::Clip>, frame: f64) -> Vec<Mat> {
    let ids: std::collections::HashSet<u32> = clip
        .map(|c| c.bones.iter().copied().collect())
        .unwrap_or_default();
    let mut parent: Vec<Option<usize>> = vec![None; nodes.len()];
    for n in nodes {
        for &c in &n.children {
            if let Some(slot) = parent.get_mut(c as usize) {
                *slot = Some(n.index);
            }
        }
    }
    let local = |n: &ivo::Node| -> Mat {
        let track =
            clip.and_then(|c| dba::bone_id(&n.name, &ids).and_then(|id| c.tracks().get(id)));
        match track {
            Some(t) => {
                let (q, p) = t.sample(frame);
                local_matrix(
                    q.unwrap_or_else(|| mat_to_quat(&n.local)),
                    p.unwrap_or([n.local[3], n.local[7], n.local[11]]),
                )
            }
            None => n.local,
        }
    };
    let mut worlds: Vec<Option<Mat>> = vec![None; nodes.len()];
    fn world_of(
        i: usize,
        nodes: &[ivo::Node],
        parent: &[Option<usize>],
        local: &dyn Fn(&ivo::Node) -> Mat,
        worlds: &mut Vec<Option<Mat>>,
        depth: usize,
    ) -> Mat {
        if let Some(w) = worlds[i] {
            return w;
        }
        let l = local(&nodes[i]);
        let w = match parent[i] {
            Some(p) if depth < nodes.len() => {
                compose(&world_of(p, nodes, parent, local, worlds, depth + 1), &l)
            }
            _ => l,
        };
        worlds[i] = Some(w);
        w
    }
    (0..nodes.len())
        .map(|i| world_of(i, nodes, &parent, &local, &mut worlds, 0))
        .collect()
}

/// The parts of a `.cga` gear as stored, each hung on the bone of its node.
fn node_piece(p4k: &P4k, items: &ItemMaterials, cga_path: &str) -> Result<Piece, String> {
    let model = cgf_model_nodes(p4k, items, cga_path, None)?;
    if model.model.parts.is_empty() {
        return Err(format!("no part in {}", cga_path));
    }
    let clip = match extend_clip(p4k, items, cga_path) {
        Ok(c) => c,
        // INFERRED: a gear whose clip is in no file of the archive and whose model has no node to move (the Nomad's four legs name arm
        // clips that were never shipped) is modelled as it stands on the ground, so it is drawn as stored when extended, and not at all before
        Err(_) if model.nodes.is_empty() => {
            let parts = model
                .model
                .parts
                .into_iter()
                .map(|p| (p.clone(), rigid(0, p.verts.len())))
                .collect();
            return Ok(Piece {
                parts,
                motion: Motion::Still,
            });
        }
        Err(e) => return Err(e),
    };
    // one bone past the nodes stands still, for a part of no node
    let still = model.nodes.len();
    let mut parts = vec![];
    for (part, ni) in model.model.parts.iter().zip(model.part_nodes.iter()) {
        let bone = usize::try_from(*ni)
            .ok()
            .filter(|i| *i < still)
            .unwrap_or(still);
        let bone = u8::try_from(bone).map_err(|_| "too many nodes")?;
        parts.push((part.clone(), rigid(bone, part.verts.len())));
    }
    Ok(Piece {
        parts,
        motion: Motion::Nodes {
            nodes: model.nodes,
            clip,
        },
    })
}

fn piece_of(p4k: &P4k, items: &ItemMaterials, path: &str) -> Result<Piece, String> {
    if path.to_lowercase().ends_with(CGA_EXT) {
        node_piece(p4k, items, path)
    } else {
        skinned_piece(p4k, items, path)
    }
}

/// The gear of one ship: each piece is `(model path, item matrix on the hull)`.  Parts and bone matrices are in the hull's space.
pub fn gear_rig(
    p4k: &P4k,
    items: &ItemMaterials,
    pieces: &[(String, Mat)],
) -> Result<GearRig, String> {
    let mut failed = vec![];
    let mut built: Vec<(Piece, Mat)> = vec![];
    for (path, m) in pieces {
        // a gear that cannot be built (a missing file, no clip) is left out: the others of the ship are still drawn
        match piece_of(p4k, items, path) {
            Ok(p) => built.push((p, *m)),
            Err(e) => failed.push(e),
        }
    }
    let mut rig = GearRig {
        samples: vec![vec![]; GEAR_STEPS + 1],
        seconds: built
            .iter()
            .map(|(p, _)| p.motion.seconds())
            .fold(0.0, f64::max),
        ..GearRig::default()
    };
    for (piece, m) in built {
        // a shorter clip has ended before the longest one: every piece starts to move at once and keeps its own speed
        let own = piece.motion.seconds();
        let back = inv34(&m);
        let mut samples: Vec<Vec<Mat>> = (0..=GEAR_STEPS)
            .map(|k| {
                let share = k as f64 / GEAR_STEPS as f64;
                let at = if own > 0.0 {
                    (share * rig.seconds / own).min(1.0)
                } else {
                    share
                };
                piece
                    .motion
                    .matrices(at)
                    .iter()
                    .map(|b| compose(&m, &compose(b, &back)))
                    .collect()
            })
            .collect();
        if let Motion::Nodes { .. } = piece.motion {
            samples.iter_mut().for_each(|s| s.push(IDENTITY));
        }
        let count = samples.first().map_or(0, Vec::len);
        if rig.bones + count > MAX_BONES {
            failed.push("too many bones".to_string());
            continue;
        }
        for (all, own_sample) in rig.samples.iter_mut().zip(samples) {
            all.extend(own_sample);
        }
        for (p, mut skin) in piece.parts {
            skin.bi
                .iter_mut()
                .for_each(|b| *b = (usize::from(*b) + rig.bones) as u8);
            let p = move_part_with_normals(&p, &m);
            push_part(&mut rig, p, skin);
        }
        rig.bones += count;
    }
    match failed.first() {
        Some(e) if rig.scene.parts.is_empty() => Err(e.clone()),
        _ => Ok(rig),
    }
}

/// Adds a part (in the hull's space) and its skin to a rig, its material as one of the scene's slots.
pub(crate) fn push_part(rig: &mut GearRig, p: MPart, skin: PartSkin) {
    let key = p.key.clone().unwrap_or_default();
    let slot = Slot {
        src: SLOT_SOURCE.into(),
        cls: None,
        mtl: Some(key.0).filter(|m| !m.is_empty()),
        sub: key.1,
        keeps: false,
    };
    let at = match rig.scene.slots.iter().position(|s| *s == slot) {
        Some(i) => i,
        None => {
            rig.scene.slots.push(slot);
            rig.scene.slots.len() - 1
        }
    };
    rig.scene.parts.push(ScenePart {
        name: p.name,
        verts: p.verts,
        tris: p.tris,
        uv: p.uv,
 uv2: p.uv2,
        slot: at,
        nrm: p.nrm,
        tan: p.tan,
        vc: p.vc,
    });
    rig.skins.push(skin);
}

/// Column-major 4x4 floats, as the page's bone textures take them.
fn bone_bytes<'a>(matrices: impl Iterator<Item = &'a Mat>) -> Vec<u8> {
    matrices
        .flat_map(|m| {
            [
                m[0], m[4], m[8], 0.0, m[1], m[5], m[9], 0.0, m[2], m[6], m[10], 0.0, m[3], m[7],
                m[11], 1.0,
            ]
        })
        .flat_map(|v| (v as f32).to_le_bytes())
        .collect()
}

/// A rig as JSON: the model (`weaponmodel::model_json`) with the skin of every part (`bi`, `bw`) and the movement, `anim` = {seconds, bones,
/// samples, frames: base64 of the samples' column-major 4x4 matrices, sample after sample}.
pub fn rig_json(rig: &GearRig) -> Value {
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let mut out = model_json(&rig.scene);
    if let Some(parts) = out["parts"].as_array_mut() {
        for (part, skin) in parts.iter_mut().zip(&rig.skins) {
            part["bi"] = json!(b64(&skin.bi));
            part["bw"] = json!(b64(&skin.bw));
        }
    }
    out["anim"] = json!({
        "seconds": rig.seconds,
        "bones": rig.bones,
        "samples": rig.samples.len(),
        "frames": b64(&bone_bytes(rig.samples.iter().flatten())),
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_extend_animation_is_named_by_a_word() {
        let anims = [
            "landing_gear_compress",
            "x_landinggear_extend",
            "landing_gear_deploy",
            "door_open",
        ];
        let info = dba::ChrParams {
            anims: anims
                .iter()
                .map(|k| (k.to_string(), String::new()))
                .collect(),
            ..Default::default()
        };
        assert_eq!(
            extend_names(&info),
            vec!["x_landinggear_extend", "landing_gear_deploy"]
        );
    }

    #[test]
    fn a_port_moves_with_the_bone_nearest_to_it() {
        let bone = |ap: [f64; 3]| Bone {
            name: String::new(),
            crc: 0,
            parent: -1,
            rq: [0.0, 0.0, 0.0, 1.0],
            rp: ap,
            aq: [0.0, 0.0, 0.0, 1.0],
            ap,
        };
        let bones = [
            bone([0.0, 0.0, 0.0]),
            bone([0.0, 7.0, 0.0]),
            bone([0.0, 10.5, -0.8]),
        ];
        assert_eq!(nearest_bone(&bones, [0.0, 10.75, -0.8]), Some(2));
        assert_eq!(nearest_bone(&[], [0.0; 3]), None);
    }

    /// The lowest point of what is seen of a rig at a sample.
    fn low(rig: &GearRig, sample: usize) -> f64 {
        let mats = &rig.samples[sample];
        let mut lowest = f64::MAX;
        for (part, skin) in rig.scene.parts.iter().zip(&rig.skins) {
            for (k, v) in part.verts.iter().enumerate() {
                let mut z = 0.0;
                let mut seen = false;
                for c in 4 * k..4 * k + 4 {
                    let m = &mats[usize::from(skin.bi[c])];
                    let w = f64::from(skin.bw[c]) / 255.0;
                    seen |= w > 0.0 && *m != HIDDEN;
                    z += w * (m[8] * v[0] + m[9] * v[1] + m[10] * v[2] + m[11]);
                }
                if seen {
                    lowest = lowest.min(z);
                }
            }
        }
        lowest
    }

    const UP: usize = 0;
    const DOWN: usize = GEAR_STEPS;

    #[test]
    fn a_rig_names_its_bones_per_vertex_and_its_samples() {
        let rig = GearRig {
            skins: vec![rigid(3, 2)],
            bones: 1,
            samples: vec![vec![IDENTITY]; 2],
            seconds: 2.5,
            ..GearRig::default()
        };
        assert_eq!(rig.skins[0].bi, [3, 0, 0, 0, 3, 0, 0, 0]);
        assert_eq!(rig.skins[0].bw, [255, 0, 0, 0, 255, 0, 0, 0]);
        // a matrix with a move goes out column by column, the move in the last one
        let moved = [1.0, 0.0, 0.0, 7.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let bytes = bone_bytes([moved].iter());
        assert_eq!(
            (
                bytes.len(),
                f32::from_le_bytes(bytes[48..52].try_into().unwrap())
            ),
            (64, 7.0)
        );
        let out = rig_json(&rig);
        assert_eq!(
            (
                out["anim"]["samples"].as_u64(),
                out["anim"]["bones"].as_u64()
            ),
            (Some(2), Some(1))
        );
    }

    #[test]
    fn skin_bones_map_to_the_skeleton_by_crc_then_by_ancestor() {
        let b = |crc: u32, parent: i32| Bone {
            name: String::new(),
            crc,
            parent,
            rq: [0.0, 0.0, 0.0, 1.0],
            rp: [0.0; 3],
            aq: [0.0, 0.0, 0.0, 1.0],
            ap: [0.0; 3],
        };
        let full = [b(10, -1), b(20, 0), b(30, 1)];
        let part = [b(20, -1), b(99, 0), b(30, 1)];
        assert_eq!(bone_map(&full, &part), vec![1, 1, 2]);
    }

    /// Real archive: the Cutlass front gear hangs lower extended than retracted.  Skips without the archive.
    #[test]
    fn real_archive_cutlass_front_gear_goes_down() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(std::path::Path::new(&path)) else {
            return;
        };
        let Ok(items) = ItemMaterials::load(&p4k) else {
            return;
        };
        let cdf = "Data/Objects/Spaceships/Ships/DRAK/Cutlass/LandingGear/DRAK_Cutlass_Landing_Gear_Front.cdf";
        let rig = gear_rig(&p4k, &items, &[(cdf.to_string(), IDENTITY)]).expect("rig");
        assert!(!rig.scene.parts.is_empty());
        assert!(low(&rig, DOWN) < low(&rig, UP) - 0.5);
        // half way out it is between the two ends, and it takes a while
        assert!(low(&rig, GEAR_STEPS / 2) > low(&rig, DOWN) && rig.seconds > 0.5);
    }

    /// Real archive: ships of other makers get their gear from the landing-system record (a Hornet's clip is `landing_gear_deploy`, a
    /// Prospector's `..._extend`), not from the file name.  Skips without the archive.
    #[test]
    fn real_archive_gear_of_other_ship_classes() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(std::path::Path::new(&path)) else {
            return;
        };
        let Ok(items) = ItemMaterials::load(&p4k) else {
            return;
        };
        let ships = crate::ships::Ships::new(&items, &p4k);
        for cls in ["ANVL_Hornet_F7A_Mk2", "MISC_Prospector", "AEGS_Gladius"] {
            let pieces = ships.gear_pieces(cls);
            assert_eq!(pieces.len(), 3, "{}", cls);
            let rig = gear_rig(&p4k, &items, &pieces).expect("rig");
            assert!(
                !rig.scene.parts.is_empty() && rig.skins.len() == rig.scene.parts.len(),
                "{}",
                cls
            );
            assert!(rig.samples.iter().all(|s| s.len() == rig.bones), "{}", cls);
        }
    }

    fn node(index: usize, children: Vec<u16>, tx: f64) -> ivo::Node {
        let m = [1.0, 0.0, 0.0, tx, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        ivo::Node {
            index,
            name: format!("n{}", index),
            props: String::new(),
            world: m,
            local: m,
            key: 0,
            ntype: 0,
            bbox: [0.0; 6],
            phys_flags: 0,
            num_tris: 0,
            num_verts: 0,
            children,
            mat_ids: vec![],
        }
    }

    /// Real archive: the classes whose own `.chrparams` does not lead to their extend clip find it by the archive-wide clip index, and the
    /// Nomad (no clip in the archive) is drawn as stored when extended.  Skips without the archive.
    #[test]
    fn real_archive_gear_found_by_the_clip_index() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(std::path::Path::new(&path)) else {
            return;
        };
        let Ok(items) = ItemMaterials::load(&p4k) else {
            return;
        };
        let ships = crate::ships::Ships::new(&items, &p4k);
        for cls in [
            "CRUS_Spirit_A1",
            "DRAK_Ironclad",
            "GLSN_Basher",
            "RSI_Apollo_Medivac",
            "CRUS_Intrepid",
        ] {
            let pieces = ships.gear_pieces(cls);
            assert!(!pieces.is_empty(), "{}", cls);
            let rig = gear_rig(&p4k, &items, &pieces).expect("rig");
            assert!(!rig.scene.parts.is_empty(), "{}", cls);
            assert!(
                low(&rig, DOWN) < low(&rig, UP) - 0.1,
                "{}: {} vs {}",
                cls,
                low(&rig, DOWN),
                low(&rig, UP)
            );
        }
        let pieces = ships.gear_pieces("CNOU_Nomad");
        assert!(!gear_rig(&p4k, &items, &pieces)
            .expect("rig")
            .scene
            .parts
            .is_empty());
    }

    #[test]
    fn node_rest_worlds_chain_the_locals_down_the_tree() {
        let nodes = [
            node(0, vec![1], 1.0),
            node(1, vec![2], 2.0),
            node(2, vec![], 4.0),
        ];
        let w = node_worlds(&nodes, None, 0.0);
        assert_eq!([w[0][3], w[1][3], w[2][3]], [1.0, 3.0, 7.0]);
    }

    /// Real archive: gear that is a `.cga` model (node-animated, no skeleton) moves and reaches lower extended.  Skips without
    /// the archive.
    #[test]
    fn real_archive_cga_gear_goes_down() {
        let Ok(path) = std::env::var("P4K_PATH") else {
            return;
        };
        let Ok(p4k) = P4k::open(std::path::Path::new(&path)) else {
            return;
        };
        let Ok(items) = ItemMaterials::load(&p4k) else {
            return;
        };
        let ships = crate::ships::Ships::new(&items, &p4k);
        for cls in [
            "CRUS_Starlifter_M2",
            "RSI_Perseus",
            "ANVL_Paladin",
            "RSI_Aurora_Mk2",
            "RSI_Constellation_Andromeda_GS",
        ] {
            let pieces = ships.gear_pieces(cls);
            assert!(!pieces.is_empty(), "{}", cls);
            let rig = gear_rig(&p4k, &items, &pieces).expect("rig");
            assert!(!rig.scene.parts.is_empty(), "{}", cls);
            assert!(
                low(&rig, DOWN) < low(&rig, UP) - 0.3,
                "{}: {} vs {}",
                cls,
                low(&rig, DOWN),
                low(&rig, UP)
            );
        }
    }
}

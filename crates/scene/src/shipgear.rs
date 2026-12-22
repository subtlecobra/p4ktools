//! The landing gear of a ship, baked into its two end poses (retracted, extended) so the page can draw one of them per ship.
//!
//! * CONFIRMED on the archive (Cutlass): the gear are `.cdf` models (a `.chr` skeleton and one `CA_SKIN` part each) hung on the hull's
//!   `hardpoint_Landing_Gear_*` helpers (`Ships::gear_pieces`); the `.chrparams` next to the `.chr` names the clip `landing_gear_extend` (a `.caf` in a `.dba`).  The
//!   mannequin database plays Deploy as that clip and Retract as the same clip at speed -1, so the first frame is the retracted pose and the
//!   last one the extended pose.
//! * Skinning is the character's (`heldskin.rs`): the mesh is in the bind pose of the `.chr`; a `.skin` bone maps to the `.chr` bone of the
//!   same name CRC32 (the nearest known ancestor otherwise); a bone without a track keeps its rest pose.
//! * INFERRED: the mesh of an item is authored on the helper's frame, so the item matrix of the loadout places it on the hull (as for every other
//!   loadout item).

use std::collections::HashMap;
use std::sync::Arc;

use p4k::P4k;
use p4k_formats::skeleton::{self, Bone, Q, V};
use p4k_formats::{cdf, dba, ivo};

use crate::heldskin::local_pose;
use crate::itemmaterials::ItemMaterials;
use crate::weaponmodel::{move_part, skin_own_material, skin_parts, strip_mtl, Mat, MPart, Scene, ScenePart, Slot};

/// The animation the engine plays to put the gear down (ADB `Landing_Gear` Deploy; Retract is the same clip backwards).  CONFIRMED on the
/// archive: the `.chrparams` names it `landing_gear_extend` (Cutlass), `landing_gear_deploy` (Hornet, Zeus, Idris, Talon) or
/// `<maker>_<ship>_landinggear_extend` (Prospector): the name of the animation holds one of these words, and the compress one is another.
pub const EXTEND_WORDS: [&str; 2] = ["extend", "deploy"];
const COMPRESS_WORD: &str = "compress";
/// Slot source of the gear parts: their material is the one the files name (no per-attachment look).
const SLOT_SOURCE: &str = "body";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GearPose {
    Retracted,
    Extended,
}

impl GearPose {
    pub fn parse(text: &str) -> Option<GearPose> {
        match text {
            "up" => Some(GearPose::Retracted),
            "down" => Some(GearPose::Extended),
            _ => None,
        }
    }
}

fn read(p4k: &P4k, path: &str, ext: &str) -> Result<Vec<u8>, String> {
    let ent = p4k.find_path(path, ext).ok_or_else(|| format!("not in the archive: {}", path))?;
    p4k.read(ent).map_err(|e| e.to_string())
}

/// The extend clip of the skeleton `chr_path` (its `.chrparams` and the `.dba` it names), or an error.
fn extend_clip(p4k: &P4k, chr_path: &str) -> Result<Arc<dba::Clip>, String> {
    let stem = &chr_path[..chr_path.rfind('.').unwrap_or(chr_path.len())];
    let info = dba::parse_chrparams(&read(p4k, &format!("{}.chrparams", stem), ".chrparams")?).map_err(|e| e.to_string())?;
    let mut dbas = vec![];
    for t in &info.tracks {
        if let Ok(d) = read(p4k, t, ".dba").and_then(|b| dba::parse_dba(&b).map_err(|e| e.to_string())) {
            dbas.push(Arc::new(d));
        }
    }
    extend_names(&info).into_iter().find_map(|name| dba::clip_for(&info, &dbas, name)).ok_or_else(|| format!("no {} clip for {}", EXTEND_WORDS.join(" or "), chr_path))
}

/// The animation names of a `.chrparams` that put the gear down.
fn extend_names(info: &dba::ChrParams) -> Vec<&str> {
    info.anims.iter().map(|(k, _)| k.as_str()).filter(|k| !k.contains(COMPRESS_WORD) && EXTEND_WORDS.iter().any(|w| k.contains(w))).collect()
}

/// The frame of `clip` that is the pose `pose` (the first = retracted, the last = extended).
fn frame_of(clip: &dba::Clip, pose: GearPose) -> f64 {
    match pose {
        GearPose::Retracted => 0.0,
        GearPose::Extended => clip.frames as f64,
    }
}

fn pairs(v: &[[f32; 7]]) -> Vec<(Q, V)> {
    v.iter().map(|x| ([x[0] as f64, x[1] as f64, x[2] as f64, x[3] as f64], [x[4] as f64, x[5] as f64, x[6] as f64])).collect()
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

fn rotate(m: &(Q, V), v: V) -> V {
    skeleton::qrot(m.0, v)
}

fn apply(m: &(Q, V), v: V) -> V {
    let r = rotate(m, v);
    [r[0] + m.1[0], r[1] + m.1[1], r[2] + m.1[2]]
}

/// One skinned part of a `.cdf` in `pose`, in the model space of the `.chr`: each vertex is the weighted sum of its bones' skinning transforms.
fn pose_parts(p4k: &P4k, items: &ItemMaterials, cdf_path: &str, pose: GearPose) -> Result<Vec<MPart>, String> {
    let c = cdf::parse_cdf(&read(p4k, cdf_path, ".cdf")?).map_err(|e| e.to_string())?;
    let bones = skeleton::parse_bones(&read(p4k, &c.model, ".chr")?).map_err(|e| e.to_string())?;
    let clip = extend_clip(p4k, &c.model)?;
    let local = pairs(&local_pose(&bones, &clip, frame_of(&clip, pose)));
    let world = skeleton::world_poses(&bones, &local);
    let bind: Vec<(Q, V)> = bones.iter().map(|b| (b.aq, b.ap)).collect();
    let skin_mats = skeleton::skin_matrices(&world, &bind);
    let mut out = vec![];
    for a in c.attachments.iter().filter(|a| a.atype == "CA_SKIN" && !a.binding.is_empty()) {
        let skin_bytes = read(p4k, &a.binding, ".skin")?;
        let part_bones = skeleton::parse_bones(&skin_bytes).map_err(|e| e.to_string())?;
        let map = bone_map(&bones, &part_bones);
        let stem = &a.binding[..a.binding.rfind('.').unwrap_or(a.binding.len())];
        let skinm = read(p4k, &format!("{}.skinm", stem), ".skinm")?;
        let meshes = ivo::parse_cgfm(&skinm).map_err(|e| e.to_string())?;
        let mesh = meshes.first().ok_or("no mesh")?;
        let (idx, wts) = skeleton::mesh_skin(mesh).map_err(|e| e.to_string())?;
        let pick = [a.material.as_str(), c.material.as_str()].into_iter().find(|m| !m.is_empty()).unwrap_or("");
        let mut mtl = strip_mtl(&pick.replace('\\', "/"));
        if mtl.is_empty() {
            mtl = skin_own_material(p4k, items, &a.binding);
        }
        for mut p in skin_parts(p4k, &a.binding, &mtl) {
            for (k, &s) in p.src.iter().enumerate() {
                let (Some(bi), Some(bw)) = (idx.get(s as usize), wts.get(s as usize)) else { continue };
                let total: f64 = bw.iter().map(|w| *w as f64).sum();
                if total <= 0.0 {
                    continue;
                }
                let (v, n) = (p.verts[k], p.nrm.get(k).copied());
                let (mut pv, mut pn) = ([0.0; 3], [0.0; 3]);
                for (i, w) in bi.iter().zip(bw.iter()).filter(|(_, w)| **w != 0) {
                    let m = &skin_mats[map.get(*i as usize).copied().unwrap_or(0)];
                    let f = *w as f64 / total;
                    let moved = apply(m, v);
                    let turned = n.map(|n| rotate(m, n));
                    for d in 0..3 {
                        pv[d] += f * moved[d];
                        pn[d] += f * turned.map_or(0.0, |t| t[d]);
                    }
                }
                p.verts[k] = pv;
                if n.is_some() {
                    let len = (pn[0] * pn[0] + pn[1] * pn[1] + pn[2] * pn[2]).sqrt();
                    p.nrm[k] = if len > 0.0 { [pn[0] / len, pn[1] / len, pn[2] / len] } else { n.unwrap_or(pn) };
                }
            }
            // the stored tangent frame no longer matches the moved surface: the renderer derives its own
            p.tan.clear();
            out.push(p);
        }
    }
    Ok(out)
}

/// The gear of one ship in `pose`: each piece is `(cdf path, item matrix on the hull)`.  Parts are in the hull's space.
pub fn gear_scene(p4k: &P4k, items: &ItemMaterials, pieces: &[(String, Mat)], pose: GearPose) -> Result<Scene, String> {
    let mut sc = Scene::default();
    let mut failed = vec![];
    for (path, m) in pieces {
        // a gear that cannot be built (a missing file, no clip) is left out: the others of the ship are still drawn
        let parts = match pose_parts(p4k, items, path, pose) {
            Ok(p) => p,
            Err(e) => {
                failed.push(e);
                continue;
            }
        };
        for p in parts {
            let p = move_part(&p, m);
            let key = p.key.clone().unwrap_or_default();
            let slot = Slot { src: SLOT_SOURCE.into(), cls: None, mtl: Some(key.0).filter(|m| !m.is_empty()), sub: key.1 };
            let at = match sc.slots.iter().position(|s| *s == slot) {
                Some(i) => i,
                None => {
                    sc.slots.push(slot);
                    sc.slots.len() - 1
                }
            };
            sc.parts.push(ScenePart { name: p.name, verts: p.verts, tris: p.tris, uv: p.uv, slot: at, nrm: p.nrm, tan: p.tan, vc: p.vc });
        }
    }
    match failed.first() {
        Some(e) if sc.parts.is_empty() => Err(e.clone()),
        _ => Ok(sc),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_extend_animation_is_named_by_a_word() {
        let anims = ["landing_gear_compress", "x_landinggear_extend", "landing_gear_deploy", "door_open"];
        let info = dba::ChrParams { anims: anims.iter().map(|k| (k.to_string(), String::new())).collect(), ..Default::default() };
        assert_eq!(extend_names(&info), vec!["x_landinggear_extend", "landing_gear_deploy"]);
    }

    #[test]
    fn poses_are_parsed() {
        assert_eq!(GearPose::parse("up"), Some(GearPose::Retracted));
        assert_eq!(GearPose::parse("down"), Some(GearPose::Extended));
        assert_eq!(GearPose::parse("half"), None);
    }

    #[test]
    fn skin_bones_map_to_the_skeleton_by_crc_then_by_ancestor() {
        let b = |crc: u32, parent: i32| Bone { name: String::new(), crc, parent, rq: [0.0, 0.0, 0.0, 1.0], rp: [0.0; 3], aq: [0.0, 0.0, 0.0, 1.0], ap: [0.0; 3] };
        let full = [b(10, -1), b(20, 0), b(30, 1)];
        let part = [b(20, -1), b(99, 0), b(30, 1)];
        assert_eq!(bone_map(&full, &part), vec![1, 1, 2]);
    }

    /// Real archive: the Cutlass front gear hangs lower extended than retracted.  Skips without the archive.
    #[test]
    fn real_archive_cutlass_front_gear_goes_down() {
        let Ok(path) = std::env::var("P4K_PATH") else { return };
        let Ok(p4k) = P4k::open(std::path::Path::new(&path)) else { return };
        let Ok(items) = ItemMaterials::load(&p4k) else { return };
        let cdf = "Data/Objects/Spaceships/Ships/DRAK/Cutlass/LandingGear/DRAK_Cutlass_Landing_Gear_Front.cdf";
        let low = |pose| {
            let parts = pose_parts(&p4k, &items, cdf, pose).expect("parts");
            assert!(!parts.is_empty());
            parts.iter().flat_map(|p| p.verts.iter().map(|v| v[2])).fold(f64::MAX, f64::min)
        };
        assert!(low(GearPose::Extended) < low(GearPose::Retracted) - 0.5);
    }

    /// Real archive: ships of other makers get their gear from the landing-system record (a Hornet's clip is `landing_gear_deploy`, a
    /// Prospector's `..._extend`), not from the file name.  Skips without the archive.
    #[test]
    fn real_archive_gear_of_other_ship_classes() {
        let Ok(path) = std::env::var("P4K_PATH") else { return };
        let Ok(p4k) = P4k::open(std::path::Path::new(&path)) else { return };
        let Ok(items) = ItemMaterials::load(&p4k) else { return };
        let ships = crate::ships::Ships::new(&items, &p4k);
        for cls in ["ANVL_Hornet_F7A_Mk2", "MISC_Prospector", "AEGS_Gladius"] {
            let pieces = ships.gear_pieces(cls);
            assert_eq!(pieces.len(), 3, "{}", cls);
            let up = gear_scene(&p4k, &items, &pieces, GearPose::Retracted).expect("up");
            let down = gear_scene(&p4k, &items, &pieces, GearPose::Extended).expect("down");
            assert!(!up.parts.is_empty() && up.parts.len() == down.parts.len(), "{}", cls);
        }
    }
}

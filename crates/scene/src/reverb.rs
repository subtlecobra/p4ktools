//! The reverb of the place a listener is in.  The game measures how shut in the listener is and how big the room is, and
//! picks the `AudioEnvironment` record of the DataCore whose ranges hold both; the record names a Wwise environment, and
//! the bank of that name's auxiliary bus holds its impulse response.

use p4k::P4k;
use p4k_formats::bnk::{self, fnv1};
use p4k_formats::convolution::{self, ImpulseResponse};
use p4k_formats::dcb::Value;
use p4k_formats::error::u32_at;

use crate::itemmaterials::ItemMaterials;

const RECORD_STRUCT: &str = "AudioEnvironment";
const RECORD_DEPTH: usize = 2;
const BANK_PREFIX: &str = "data/sounds/wwise/auxb_verb_";
const BANK_SUFFIX: &str = ".bnk";
const T_AUX_BUS: u8 = 18;

#[derive(Debug, Clone, PartialEq)]
pub struct Environment {
    /// The Wwise environment.
    pub name: String,
    /// The least and most of how shut in the listener is, 0 to 1.
    pub interiority: [f32; 2],
    /// The least and most size of the room, metres (INFERRED unit).
    pub size: [f32; 2],
}

fn environment(data: &Value) -> Option<Environment> {
    let number = |key| data.get(key).and_then(Value::as_f64).map(|v| v as f32);
    let range = |least, most| Some([number(least)?, number(most)?]);
    Some(Environment {
        name: data.get("wwiseEnvironmentName").and_then(Value::as_str).filter(|n| !n.is_empty())?.to_string(),
        interiority: range("interiorityMinimum", "interiorityMaximum")?,
        size: range("sizeMinimum", "sizeMaximum")?,
    })
}

/// The environments the DataCore defines, the smallest rooms first.
pub fn environments(items: &ItemMaterials) -> Vec<Environment> {
    let Some(dcb) = items.datacore() else { return Vec::new() };
    let mut out: Vec<Environment> = (0..dcb.n_rec)
        .filter_map(|i| dcb.record(i).ok().filter(|r| r.struct_name == RECORD_STRUCT))
        .filter_map(|r| environment(&dcb.record_data(&r, RECORD_DEPTH).ok()?))
        .collect();
    out.sort_by(|a, b| a.size[0].total_cmp(&b.size[0]).then_with(|| a.name.cmp(&b.name)));
    out
}

/// Whether the bank defines the auxiliary bus of this id.
fn has_bus(bank: &[u8], id: u32) -> bool {
    bnk::objects(bank).is_ok_and(|objects| objects.iter().any(|&(ty, body)| ty == T_AUX_BUS && u32_at(body, 0) == Ok(id)))
}

/// The impulse response of the environment `name`; None when no bank has its bus or its response does not read.
pub fn impulse_response(p4k: &P4k, name: &str) -> Option<ImpulseResponse> {
    let id = fnv1(name);
    p4k.with_ext(BANK_SUFFIX)
        .filter(|e| e.name.to_ascii_lowercase().replace('\\', "/").starts_with(BANK_PREFIX))
        .filter_map(|e| p4k.read(e).ok())
        .find(|bank| has_bus(bank, id))
        .and_then(|bank| convolution::impulse_response(&bank).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use p4k_formats::dcb::Obj;

    #[test]
    fn a_record_without_a_name_is_no_environment() {
        let record = |name: &str| {
            let numbers = ["interiorityMinimum", "interiorityMaximum", "sizeMinimum", "sizeMaximum"];
            let mut fields = vec![("wwiseEnvironmentName".to_string(), Value::Str(name.to_string()))];
            fields.extend(numbers.iter().enumerate().map(|(i, n)| (n.to_string(), Value::Float(i as f64))));
            Value::Obj(Obj { struct_name: RECORD_STRUCT.to_string(), fields })
        };
        assert_eq!(environment(&record("")), None);
        let found = environment(&record("VERB_Made_Up")).unwrap();
        assert_eq!((found.interiority, found.size), ([0.0, 1.0], [2.0, 3.0]));
    }
}

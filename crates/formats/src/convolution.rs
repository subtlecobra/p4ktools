//! The impulse response of a Wwise Convolution Reverb, as a bank keeps it: the data of its one media.
//!
//! EMPIRICAL on the 88 banks of the live archive (the sizes add up in every one, and the second half of every partition's
//! inverse transform is zero, as that of a zero-padded block is):
//!
//! * The `DATA` chunk holds `PLUG`, a size, then chunks `hash`, `junk` and `data`.
//! * `data` begins with u32 words: 0 (unknown), 1 the transform length (2048), 2 the sample rate, 3 the channel
//!   configuration (bits 0..8 the count, 8..12 the kind: 1 speakers, 2 ambisonics), 4 the partitions of the whole
//!   response, 5 f32 its reverberation time in seconds (INFERRED from the values), 6 f32 a level in dB (UNKNOWN, not
//!   applied), 7 the partitions stored, 8 the frequency bins stored per channel, 9 the samples of a partition (1024),
//!   10..13 (unknown).
//! * From byte 52, u16 per stored partition after the second: its bins.  The first two have 1024 (the second what is left
//!   of word 8, when that is less).
//! * From the next multiple of 16: per channel, per partition, its bins from 0 upwards as (real, imaginary) pairs of
//!   bfloat16 (the upper half of an f32).  The bins not stored, the highest, are zero.

use crate::bnk;
use crate::error::{u16_at, u32_at, Error, Result};

const DATA_CHUNK: &str = "DATA";
const PLUG: &[u8] = b"PLUG";
const PLUG_HEAD: usize = 8;
const SAMPLES_CHUNK: &[u8] = b"data";
const CHUNK_HEAD: usize = 8;
const WORD_TRANSFORM: usize = 4;
const WORD_RATE: usize = 8;
const WORD_CHANNELS: usize = 12;
const WORD_STORED: usize = 28;
const WORD_BINS: usize = 32;
const SIZES_AT: usize = 52;
const ALIGN: usize = 16;
/// Partitions whose bins are not in the list: the first two.
const UNLISTED: usize = 2;
/// The samples of a partition, half a transform.
const PARTITION: usize = 1024;
const TRANSFORM: usize = 2 * PARTITION;
const PAIR_BYTES: usize = 4;
const CHANNEL_COUNT: u32 = 0xFF;
const CHANNEL_KIND_SHIFT: u32 = 8;
const CHANNEL_KIND: u32 = 0xF;
const KIND_AMBISONIC: u32 = 2;
const MAX_CHANNELS: usize = 8;
/// Longer than 87 s at 48 kHz is a misread.
const MAX_PARTITIONS: usize = 4096;

#[derive(Debug, Clone, PartialEq)]
pub struct ImpulseResponse {
    pub rate: u32,
    /// The channels are ambisonic components (W, Y, Z, X), not speakers.
    pub ambisonic: bool,
    /// Samples per channel, all of one length.
    pub channels: Vec<Vec<f32>>,
}

fn bad() -> Error {
    Error::msg("not a convolution impulse response")
}

/// The `data` chunk inside the bank's `PLUG` media.
fn samples_chunk(bank: &[u8]) -> Option<&[u8]> {
    let &(at, size) = bnk::chunks(bank).get(DATA_CHUNK)?;
    let media = bank.get(at..at.checked_add(size)?)?;
    let mut at = media.starts_with(PLUG).then_some(PLUG_HEAD)?;
    loop {
        let head = media.get(at..at + CHUNK_HEAD)?;
        let size = u32_at(head, 4).ok()? as usize;
        let body = at + CHUNK_HEAD;
        if head.starts_with(SAMPLES_CHUNK) {
            return media.get(body..body.checked_add(size)?);
        }
        at = body.checked_add(size)?;
    }
}

/// The inverse transform of `values` (length a power of two) in place, without the division by the length.
fn inverse(values: &mut [(f32, f32)]) {
    let n = values.len();
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if i < j {
            values.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let step = std::f64::consts::TAU / len as f64;
        for k in 0..len / 2 {
            let (sin, cos) = (step * k as f64).sin_cos();
            let (sin, cos) = (sin as f32, cos as f32);
            for start in (0..n).step_by(len) {
                let (a, b) = (values[start + k], values[start + k + len / 2]);
                let t = (b.0 * cos - b.1 * sin, b.0 * sin + b.1 * cos);
                values[start + k] = (a.0 + t.0, a.1 + t.1);
                values[start + k + len / 2] = (a.0 - t.0, a.1 - t.1);
            }
        }
        len *= 2;
    }
}

fn bf16(data: &[u8], at: usize) -> Result<f32> {
    let value = f32::from_bits(u32::from(u16_at(data, at)?) << 16);
    if value.is_finite() {
        Ok(value)
    } else {
        Err(bad())
    }
}

/// The impulse response a convolution reverb's bank holds.
pub fn impulse_response(bank: &[u8]) -> Result<ImpulseResponse> {
    let data = samples_chunk(bank).ok_or_else(bad)?;
    let word = |at| u32_at(data, at);
    let (rate, layout) = (word(WORD_RATE)?, word(WORD_CHANNELS)?);
    let count = (layout & CHANNEL_COUNT) as usize;
    let (stored, bins) = (word(WORD_STORED)? as usize, word(WORD_BINS)? as usize);
    if word(WORD_TRANSFORM)? as usize != TRANSFORM || !(1..=MAX_CHANNELS).contains(&count) || !(1..=MAX_PARTITIONS).contains(&stored) {
        return Err(bad());
    }
    let listed = stored.saturating_sub(UNLISTED);
    let listed: Vec<usize> = (0..listed).map(|i| u16_at(data, SIZES_AT + 2 * i).map(usize::from)).collect::<Result<_>>()?;
    let rest = bins.checked_sub(listed.iter().sum()).ok_or_else(bad)?;
    let mut sizes: Vec<usize> = (0..stored.min(UNLISTED)).map(|i| rest.saturating_sub(i * PARTITION).min(PARTITION)).collect();
    sizes.extend(listed);
    if sizes.iter().any(|&s| s > PARTITION) || sizes.iter().sum::<usize>() != bins {
        return Err(bad());
    }
    let start = (SIZES_AT + 2 * (sizes.len() - stored.min(UNLISTED))).div_ceil(ALIGN) * ALIGN;
    if data.len() < start + bins * count * PAIR_BYTES {
        return Err(bad());
    }
    let mut at = start;
    let mut channels = Vec::with_capacity(count);
    let mut block = vec![(0.0f32, 0.0f32); TRANSFORM];
    for _ in 0..count {
        let mut channel = Vec::with_capacity(stored * PARTITION);
        for &size in &sizes {
            block.fill((0.0, 0.0));
            for k in 0..size {
                let value = (bf16(data, at)?, bf16(data, at + 2)?);
                at += PAIR_BYTES;
                block[k] = value;
                // a real signal: the upper half mirrors the lower
                if k > 0 {
                    block[TRANSFORM - k] = (value.0, -value.1);
                }
            }
            inverse(&mut block);
            channel.extend(block[..PARTITION].iter().map(|v| v.0 / TRANSFORM as f32));
        }
        channels.push(channel);
    }
    Ok(ImpulseResponse { rate, ambisonic: (layout >> CHANNEL_KIND_SHIFT) & CHANNEL_KIND == KIND_AMBISONIC, channels })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up bank: two channels of one partition each, a single bin apiece.
    fn bank(bins: usize, values: &[f32]) -> Vec<u8> {
        let mut data = Vec::new();
        for word in [0, TRANSFORM as u32, 48_000, 0x3102, 1, 0, 0, 1, bins as u32, PARTITION as u32, 0, 0, 0] {
            data.extend(word.to_le_bytes());
        }
        data.resize(data.len().div_ceil(ALIGN) * ALIGN, 0);
        values.iter().for_each(|v| data.extend(((v.to_bits() >> 16) as u16).to_le_bytes()));
        let chunk = |name: &[u8], body: &[u8]| [name, &(body.len() as u32).to_le_bytes(), body].concat();
        let media = [PLUG, &[0; 4], &chunk(b"junk", &[]), &chunk(SAMPLES_CHUNK, &data)].concat();
        chunk(b"DATA", &media)
    }

    #[test]
    fn a_partition_comes_back_from_its_bins() {
        // a constant spectrum at bin 0 alone is a level
        let found = impulse_response(&bank(1, &[1024.0, 0.0, -512.0, 0.0])).unwrap();
        assert_eq!((found.rate, found.ambisonic, found.channels.len()), (48_000, false, 2));
        assert_eq!(found.channels[0].len(), PARTITION);
        assert!(found.channels[0].iter().all(|&v| v == 0.5) && found.channels[1].iter().all(|&v| v == -0.25));
    }

    #[test]
    fn a_short_or_wrong_one_is_refused() {
        assert!(impulse_response(&bank(1, &[1.0, 0.0])).is_err());
        assert!(impulse_response(&bank(PARTITION + 1, &[1.0, 0.0])).is_err());
        assert!(impulse_response(b"DATA\x04\0\0\0abcd").is_err());
        assert!(impulse_response(b"").is_err());
    }
}

use crate::bridge::Bridge;
use anyhow::{Context, Result, bail, ensure};
use std::time::Duration;
use telegram::{SendOptions, TgCallbackQuery};

mod covers;
mod finder;
mod record_items;
pub(crate) use covers::{article_cover, cover, red_packet_cover};

// Pad's Finder protocol uses ISAAC-64 with the first seed word set and
// consumes the result block backwards, in big-endian order.
fn decode_prefix(bytes: &mut [u8], key: u64) {
    if key == 0 {
        return;
    }
    fn mix(state: &mut [u64; 8]) {
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        a = a.wrapping_sub(e);
        f ^= h >> 9;
        h = h.wrapping_add(a);
        b = b.wrapping_sub(f);
        g ^= a << 9;
        a = a.wrapping_add(b);
        c = c.wrapping_sub(g);
        h ^= b >> 23;
        b = b.wrapping_add(c);
        d = d.wrapping_sub(h);
        a ^= c << 15;
        c = c.wrapping_add(d);
        e = e.wrapping_sub(a);
        b ^= d >> 14;
        d = d.wrapping_add(e);
        f = f.wrapping_sub(b);
        c ^= e << 20;
        e = e.wrapping_add(f);
        g = g.wrapping_sub(c);
        d ^= f >> 17;
        f = f.wrapping_add(g);
        h = h.wrapping_sub(d);
        e ^= g << 14;
        g = g.wrapping_add(h);
        *state = [a, b, c, d, e, f, g, h];
    }
    let mut m = [0u64; 256];
    m[0] = key;
    let mut state = [0x9e3779b97f4a7c13u64; 8];
    for _ in 0..4 {
        mix(&mut state);
    }
    for _ in 0..2 {
        for row in m.as_chunks_mut::<8>().0 {
            for (s, value) in state.iter_mut().zip(row.iter()) {
                *s = s.wrapping_add(*value);
            }
            mix(&mut state);
            row.copy_from_slice(&state);
        }
    }
    let (mut a, mut b) = (0u64, 0u64);
    for (index, block) in bytes.chunks_mut(2048).take(64).enumerate() {
        b = b.wrapping_add(index as u64 + 1);
        let mut result = [0u64; 256];
        for i in 0..256 {
            a = match i % 4 {
                0 => !(a ^ (a << 21)),
                1 => a ^ (a >> 5),
                2 => a ^ (a << 12),
                _ => a ^ (a >> 33),
            };
            a = a.wrapping_add(m[(i + 128) & 255]);
            let x = m[i];
            let y = m[((x >> 3) & 255) as usize].wrapping_add(a).wrapping_add(b);
            m[i] = y;
            b = m[((y >> 11) & 255) as usize].wrapping_add(x);
            result[i] = b;
        }
        for (slice, word) in block.chunks_mut(8).zip(result.iter().rev()) {
            for (byte, mask) in slice.iter_mut().zip(word.to_be_bytes()) {
                *byte ^= mask;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_v6_finder_vector() {
        let mut bytes = vec![0; 131073];
        bytes[..16].copy_from_slice(&0x65acb03a52ca15150d24905212201af4u128.to_be_bytes());
        decode_prefix(&mut bytes, 1274370112);
        assert_eq!(
            &bytes[..16],
            &0x000000206674797069736f6d00000200u128.to_be_bytes()
        );
        assert_eq!(bytes[131072], 0);
    }
}

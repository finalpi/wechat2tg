//! Zero-dependency FIPS-197 AES-128 (ECB & CBC) decryption with PKCS#7 unpadding
//! for WeCom (`@openim` `tpurl`/`tpauthkey`) media and encrypted WeChat stickers (`encrypturl`).

use anyhow::{Result, bail};

const SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const INV_SBOX: [u8; 256] = [
    0x52, 0x09, 0x6a, 0xd5, 0x30, 0x36, 0xa5, 0x38, 0xbf, 0x40, 0xa3, 0x9e, 0x81, 0xf3, 0xd7, 0xfb,
    0x7c, 0xe3, 0x39, 0x82, 0x9b, 0x2f, 0xff, 0x87, 0x34, 0x8e, 0x43, 0x44, 0xc4, 0xde, 0xe9, 0xcb,
    0x54, 0x7b, 0x94, 0x32, 0xa6, 0xc2, 0x23, 0x3d, 0xee, 0x4c, 0x95, 0x0b, 0x42, 0xfa, 0xc3, 0x4e,
    0x08, 0x2e, 0xa1, 0x66, 0x28, 0xd9, 0x24, 0xb2, 0x76, 0x5b, 0xa2, 0x49, 0x6d, 0x8b, 0xd1, 0x25,
    0x72, 0xf8, 0xf6, 0x64, 0x86, 0x68, 0x98, 0x16, 0xd4, 0xa4, 0x5c, 0xcc, 0x5d, 0x65, 0xb6, 0x92,
    0x6c, 0x70, 0x48, 0x50, 0xfd, 0xed, 0xb9, 0xda, 0x5e, 0x15, 0x46, 0x57, 0xa7, 0x8d, 0x9d, 0x84,
    0x90, 0xd8, 0xab, 0x00, 0x8c, 0xbc, 0xd3, 0x0a, 0xf7, 0xe4, 0x58, 0x05, 0xb8, 0xb3, 0x45, 0x06,
    0xd0, 0x2c, 0x1e, 0x8f, 0xca, 0x3f, 0x0f, 0x02, 0xc1, 0xaf, 0xbd, 0x03, 0x01, 0x13, 0x8a, 0x6b,
    0x3a, 0x91, 0x11, 0x41, 0x4f, 0x67, 0xdc, 0xea, 0x97, 0xf2, 0xcf, 0xce, 0xf0, 0xb4, 0xe6, 0x73,
    0x96, 0xac, 0x74, 0x22, 0xe7, 0xad, 0x35, 0x85, 0xe2, 0xf9, 0x37, 0xe8, 0x1c, 0x75, 0xdf, 0x6e,
    0x47, 0xf1, 0x1a, 0x71, 0x1d, 0x29, 0xc5, 0x89, 0x6f, 0xb7, 0x62, 0x0e, 0xaa, 0x18, 0xbe, 0x1b,
    0xfc, 0x56, 0x3e, 0x4b, 0xc6, 0xd2, 0x79, 0x20, 0x9a, 0xdb, 0xc0, 0xfe, 0x78, 0xcd, 0x5a, 0xf4,
    0x1f, 0xdd, 0xa8, 0x33, 0x88, 0x07, 0xc7, 0x31, 0xb1, 0x12, 0x10, 0x59, 0x27, 0x80, 0xec, 0x5f,
    0x60, 0x51, 0x7f, 0xa9, 0x19, 0xb5, 0x4a, 0x0d, 0x2d, 0xe5, 0x7a, 0x9f, 0x93, 0xc9, 0x9c, 0xef,
    0xa0, 0xe0, 0x3b, 0x4d, 0xae, 0x2a, 0xf5, 0xb0, 0xc8, 0xeb, 0xbb, 0x3c, 0x83, 0x53, 0x99, 0x61,
    0x17, 0x2b, 0x04, 0x7e, 0xba, 0x77, 0xd6, 0x26, 0xe1, 0x69, 0x14, 0x63, 0x55, 0x21, 0x0c, 0x7d,
];

const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

fn expand_key(key: &[u8; 16]) -> [[u8; 16]; 11] {
    let mut rk = [[0u8; 16]; 11];
    rk[0] = *key;
    for r in 1..=10 {
        let prev = rk[r - 1];
        let mut next = [0u8; 16];
        let t0 = SBOX[prev[13] as usize] ^ RCON[r - 1];
        let t1 = SBOX[prev[14] as usize];
        let t2 = SBOX[prev[15] as usize];
        let t3 = SBOX[prev[12] as usize];
        next[0] = prev[0] ^ t0;
        next[1] = prev[1] ^ t1;
        next[2] = prev[2] ^ t2;
        next[3] = prev[3] ^ t3;
        for i in 4..16 {
            next[i] = prev[i] ^ next[i - 4];
        }
        rk[r] = next;
    }
    rk
}

#[inline]
fn xtime(x: u8) -> u8 {
    (x << 1) ^ if (x & 0x80) != 0 { 0x1b } else { 0 }
}

#[inline]
fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    p
}

fn decrypt_block(block: &[u8; 16], rk: &[[u8; 16]; 11]) -> [u8; 16] {
    let mut s = *block;
    for i in 0..16 {
        s[i] ^= rk[10][i];
    }
    for r in (1..10).rev() {
        // InvShiftRows
        let t = s;
        s[1] = t[13];
        s[5] = t[1];
        s[9] = t[5];
        s[13] = t[9];
        s[2] = t[10];
        s[6] = t[14];
        s[10] = t[2];
        s[14] = t[6];
        s[3] = t[7];
        s[7] = t[11];
        s[11] = t[15];
        s[15] = t[3];
        // InvSubBytes + AddRoundKey
        for i in 0..16 {
            s[i] = INV_SBOX[s[i] as usize] ^ rk[r][i];
        }
        // InvMixColumns
        for col in 0..4 {
            let i = col * 4;
            let (s0, s1, s2, s3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
            s[i] = gmul(s0, 14) ^ gmul(s1, 11) ^ gmul(s2, 13) ^ gmul(s3, 9);
            s[i + 1] = gmul(s0, 9) ^ gmul(s1, 14) ^ gmul(s2, 11) ^ gmul(s3, 13);
            s[i + 2] = gmul(s0, 13) ^ gmul(s1, 9) ^ gmul(s2, 14) ^ gmul(s3, 11);
            s[i + 3] = gmul(s0, 11) ^ gmul(s1, 13) ^ gmul(s2, 9) ^ gmul(s3, 14);
        }
    }
    let t = s;
    s[1] = t[13];
    s[5] = t[1];
    s[9] = t[5];
    s[13] = t[9];
    s[2] = t[10];
    s[6] = t[14];
    s[10] = t[2];
    s[14] = t[6];
    s[3] = t[7];
    s[7] = t[11];
    s[11] = t[15];
    s[15] = t[3];
    for i in 0..16 {
        s[i] = INV_SBOX[s[i] as usize] ^ rk[0][i];
    }
    s
}

pub fn parse_aes128_key(raw_key: &str) -> Result<[u8; 16]> {
    let trimmed = raw_key.trim();
    if trimmed.len() == 32 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = [0u8; 16];
        for i in 0..16 {
            out[i] = u8::from_str_radix(&trimmed[i * 2..i * 2 + 2], 16)?;
        }
        return Ok(out);
    }
    if trimmed.len() == 16 {
        let mut out = [0u8; 16];
        out.copy_from_slice(trimmed.as_bytes());
        return Ok(out);
    }
    bail!("unsupported AES-128 key length ({})", trimmed.len())
}

fn unpad_pkcs7(mut data: Vec<u8>) -> Result<Vec<u8>> {
    let Some(&pad) = data.last() else {
        bail!("empty ciphertext");
    };
    let pad_len = usize::from(pad);
    if pad_len == 0 || pad_len > 16 || pad_len > data.len() {
        bail!("invalid PKCS#7 padding length");
    }
    if !data[data.len() - pad_len..].iter().all(|&b| b == pad) {
        bail!("invalid PKCS#7 padding bytes");
    }
    data.truncate(data.len() - pad_len);
    Ok(data)
}

/// Returns true when bytes already start with plaintext GIF / PNG / JPEG / WebP magic headers.
pub fn has_plain_image_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || (bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

/// Streams AES-128-ECB or AES-128-CBC (PKCS#7 padded) decryption from `src` to `dest`
/// in bounded 64 KiB chunks so large WeCom `tp*` files never double RAM usage.
pub fn decrypt_aes128_file_streaming(
    src: &std::path::Path,
    dest: &std::path::Path,
    key: &[u8; 16],
    use_cbc: bool,
) -> Result<u64> {
    use std::io::{Read, Write};
    let meta = std::fs::metadata(src)?;
    let total = meta.len();
    if total == 0 {
        bail!("empty ciphertext");
    }
    let mut reader = std::fs::File::open(src)?;
    let mut probe = [0u8; 16];
    let probe_n = reader.read(&mut probe)?;
    if has_plain_image_magic(&probe[..probe_n]) {
        drop(reader);
        std::fs::copy(src, dest)?;
        return Ok(total);
    }
    if !total.is_multiple_of(16) {
        bail!("AES-128 ciphertext length must be non-zero multiple of 16");
    }
    let rk = expand_key(key);
    let mut writer = std::io::BufWriter::new(std::fs::File::create(dest)?);
    let mut prev = *key;
    // Re-open from byte 0 so chunk reads stay 16-byte aligned.
    let mut reader = std::fs::File::open(src)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut rem = total;
    let mut written = 0u64;
    let mut pending: Vec<u8> = Vec::with_capacity(64 * 1024 + 16);
    while rem > 0 {
        let want = (buf.len() as u64).min(rem) as usize;
        let n = reader.read(&mut buf[..want])?;
        if n == 0 {
            bail!("unexpected EOF reading ciphertext");
        }
        rem -= n as u64;
        pending.extend_from_slice(&buf[..n]);
        let full_blocks = pending.len() / 16;
        if full_blocks == 0 {
            continue;
        }
        // Keep the very last 16-byte block until `rem == 0` so we can unpad PKCS#7 cleanly.
        let emit_blocks = if rem > 0 {
            full_blocks
        } else {
            full_blocks.saturating_sub(1)
        };
        let mut plain_chunk = Vec::with_capacity(emit_blocks * 16);
        for blk_idx in 0..emit_blocks {
            let blk: &[u8; 16] = pending[blk_idx * 16..(blk_idx + 1) * 16]
                .try_into()
                .unwrap();
            let mut plain = decrypt_block(blk, &rk);
            if use_cbc {
                for i in 0..16 {
                    plain[i] ^= prev[i];
                }
                prev = *blk;
            }
            plain_chunk.extend_from_slice(&plain);
        }
        if !plain_chunk.is_empty() {
            writer.write_all(&plain_chunk)?;
            written += plain_chunk.len() as u64;
        }
        pending.drain(..emit_blocks * 16);
    }
    if pending.len() != 16 {
        bail!("invalid final AES-128 block size");
    }
    let last_blk: &[u8; 16] = pending.as_slice().try_into().unwrap();
    let mut last_plain = decrypt_block(last_blk, &rk);
    if use_cbc {
        for i in 0..16 {
            last_plain[i] ^= prev[i];
        }
    }
    let unpadded = unpad_pkcs7(last_plain.to_vec())?;
    writer.write_all(&unpadded)?;
    writer.flush()?;
    written += unpadded.len() as u64;
    Ok(written)
}

pub fn decrypt_aes128_ecb_pkcs7(ciphertext: &[u8], key: &[u8; 16]) -> Result<Vec<u8>> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        bail!("AES-128-ECB ciphertext length must be non-zero multiple of 16");
    }
    let rk = expand_key(key);
    let mut out = Vec::with_capacity(ciphertext.len());
    let (chunks, _) = ciphertext.as_chunks::<16>();
    for blk in chunks {
        out.extend_from_slice(&decrypt_block(blk, &rk));
    }
    unpad_pkcs7(out)
}

pub fn decrypt_aes128_cbc_pkcs7(
    ciphertext: &[u8],
    key: &[u8; 16],
    iv: &[u8; 16],
) -> Result<Vec<u8>> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        bail!("AES-128-CBC ciphertext length must be non-zero multiple of 16");
    }
    let rk = expand_key(key);
    let mut out = Vec::with_capacity(ciphertext.len());
    let mut prev = *iv;
    let (chunks, _) = ciphertext.as_chunks::<16>();
    for blk in chunks {
        let mut plain = decrypt_block(blk, &rk);
        for i in 0..16 {
            plain[i] ^= prev[i];
        }
        out.extend_from_slice(&plain);
        prev = *blk;
    }
    unpad_pkcs7(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fips197_aes128_decrypt_vector() {
        // FIPS-197 Appendix C.1:
        // Key: 000102030405060708090a0b0c0d0e0f
        // Plain: 00112233445566778899aabbccddeeff
        // Cipher: 69c4e0d86a7b0430d8cdb78070b4c55a
        let key = parse_aes128_key("000102030405060708090a0b0c0d0e0f").unwrap();
        let cipher: [u8; 16] = [
            0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4,
            0xc5, 0x5a,
        ];
        let rk = expand_key(&key);
        let plain = decrypt_block(&cipher, &rk);
        assert_eq!(
            plain,
            [
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
                0xee, 0xff
            ]
        );
    }
}

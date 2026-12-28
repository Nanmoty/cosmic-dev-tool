//! 纯 Rust 的 AES-256-GCM 解密（无 AAD），用于离线解密 Chromium v10 Cookie。
//!
//! 仅实现 GCM 所需的 AES 加密方向、GHASH 与 CTR；不用于凭据库自身加密。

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

fn xtime(x: u8) -> u8 {
    let shifted = x << 1;
    if x & 0x80 != 0 {
        shifted ^ 0x1b
    } else {
        shifted
    }
}

fn expand_key(key: &[u8; 32]) -> [u8; 240] {
    let mut w = [0u8; 240];
    w[..32].copy_from_slice(key);
    let nk = 8usize;
    let mut rcon = 1u8;
    for i in nk..60 {
        let prev = (i - 1) * 4;
        let mut temp = [w[prev], w[prev + 1], w[prev + 2], w[prev + 3]];
        if i % nk == 0 {
            temp = [
                SBOX[temp[1] as usize] ^ rcon,
                SBOX[temp[2] as usize],
                SBOX[temp[3] as usize],
                SBOX[temp[0] as usize],
            ];
            rcon = xtime(rcon);
        } else if i % nk == 4 {
            temp = [
                SBOX[temp[0] as usize],
                SBOX[temp[1] as usize],
                SBOX[temp[2] as usize],
                SBOX[temp[3] as usize],
            ];
        }
        let back = (i - nk) * 4;
        for j in 0..4 {
            w[i * 4 + j] = w[back + j] ^ temp[j];
        }
    }
    w
}

/// AES-256 单块加密（供 GCM 与测试使用）。
pub(crate) fn encrypt_block(key: &[u8; 32], block: [u8; 16]) -> [u8; 16] {
    let round_keys = expand_key(key);
    let mut state = block;
    for i in 0..16 {
        state[i] ^= round_keys[i];
    }
    for round in 1..=14 {
        for i in 0..16 {
            state[i] = SBOX[state[i] as usize];
        }
        // ShiftRows（列主序：index = row + 4 * col）
        let mut shifted = [0u8; 16];
        for row in 0..4 {
            for col in 0..4 {
                shifted[row + 4 * col] = state[row + 4 * ((col + row) % 4)];
            }
        }
        state = shifted;
        if round != 14 {
            for col in 0..4 {
                let base = 4 * col;
                let (s0, s1, s2, s3) = (
                    state[base],
                    state[base + 1],
                    state[base + 2],
                    state[base + 3],
                );
                let t = s0 ^ s1 ^ s2 ^ s3;
                state[base] = s0 ^ t ^ xtime(s0 ^ s1);
                state[base + 1] = s1 ^ t ^ xtime(s1 ^ s2);
                state[base + 2] = s2 ^ t ^ xtime(s2 ^ s3);
                state[base + 3] = s3 ^ t ^ xtime(s3 ^ s0);
            }
        }
        let offset = round * 16;
        for i in 0..16 {
            state[i] ^= round_keys[offset + i];
        }
    }
    state
}

fn gf_mul(x: u128, y: u128) -> u128 {
    let mut z = 0u128;
    let mut v = y;
    for i in 0..128 {
        if (x >> (127 - i)) & 1 == 1 {
            z ^= v;
        }
        let lsb = v & 1;
        v >>= 1;
        if lsb == 1 {
            v ^= 0xe100_0000_0000_0000_0000_0000_0000_0000u128;
        }
    }
    z
}

fn ghash_mul(state: u128, h: u128) -> u128 {
    gf_mul(state, h)
}

/// 解密 `ciphertext || tag`（无 AAD）；认证失败返回 `None`。
pub(crate) fn decrypt(key: &[u8; 32], nonce: &[u8; 12], data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 16 {
        return None;
    }
    let (ciphertext, tag) = data.split_at(data.len() - 16);
    let h = u128::from_be_bytes(encrypt_block(key, [0u8; 16]));
    let mut state = 0u128;
    for chunk in ciphertext.chunks(16) {
        let mut block = [0u8; 16];
        block[..chunk.len()].copy_from_slice(chunk);
        state = ghash_mul(state ^ u128::from_be_bytes(block), h);
    }
    let len_block = ((ciphertext.len() as u64) * 8) as u128;
    state = ghash_mul(state ^ len_block, h);
    let mut j0 = [0u8; 16];
    j0[..12].copy_from_slice(nonce);
    j0[15] = 1;
    let mask = u128::from_be_bytes(encrypt_block(key, j0));
    let expected = (state ^ mask).to_be_bytes();
    let mut diff = 0u8;
    for i in 0..16 {
        diff |= expected[i] ^ tag[i];
    }
    if diff != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(ciphertext.len());
    let mut counter: u32 = 2;
    for chunk in ciphertext.chunks(16) {
        let mut ctr = [0u8; 16];
        ctr[..12].copy_from_slice(nonce);
        ctr[12..].copy_from_slice(&counter.to_be_bytes());
        let keystream = encrypt_block(key, ctr);
        for (i, byte) in chunk.iter().enumerate() {
            out.push(byte ^ keystream[i]);
        }
        counter = counter.wrapping_add(1);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex"))
            .collect()
    }

    #[test]
    fn aes256_block_vector() {
        let key: [u8; 32] = hex("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f")
            .try_into()
            .expect("key");
        let plaintext: [u8; 16] = hex("00112233445566778899aabbccddeeff")
            .try_into()
            .expect("pt");
        let ciphertext = encrypt_block(&key, plaintext);
        assert_eq!(ciphertext.to_vec(), hex("8ea2b7ca516745bfeafc49904b496089"));
    }

    #[test]
    fn aes256_gcm_vector_empty_aad() {
        let key = [0u8; 32];
        let nonce = [0u8; 12];
        let plaintext = [0u8; 16];
        let tag = hex("d0d1c8a799996bf0265b98b5d48ab919");
        let expected_ct = hex("cea7403d4d606b6e074ec5d3baf39d18");
        let mut data = expected_ct.clone();
        data.extend_from_slice(&tag);
        let decrypted = decrypt(&key, &nonce, &data).expect("decrypt");
        assert_eq!(decrypted, plaintext.to_vec());
        // 篡改密文必须认证失败
        let mut tampered = data.clone();
        tampered[0] ^= 1;
        assert!(decrypt(&key, &nonce, &tampered).is_none());
    }
}

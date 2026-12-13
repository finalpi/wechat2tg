use crate::bridge::Bridge;
use anyhow::{Context, Result, bail, ensure};
use std::time::Duration;
use telegram::{SendOptions, TgCallbackQuery};

mod covers;
mod finder;
mod record_items;
pub(crate) mod telegraph;
pub(crate) use covers::{article_cover, cover, red_packet_cover};

fn decode_prefix(bytes: &mut [u8], key: u64) {
    bridge_core::decode_channels_prefix(bytes, key);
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

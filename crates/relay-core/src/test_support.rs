use ring::rand::{SystemRandom, generate};
use std::path::PathBuf;

mod fixture_root;

pub(crate) fn temp_root(label: &str) -> PathBuf {
    fixture_root::create(label, &hex::encode(random_bytes::<16>()))
}

pub(crate) fn random_bytes<const N: usize>() -> [u8; N] {
    generate::<[u8; N]>(&SystemRandom::new()).unwrap().expose()
}

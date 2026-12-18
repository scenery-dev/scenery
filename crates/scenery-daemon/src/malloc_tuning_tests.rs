#![allow(clippy::unwrap_used)]
use super::*;

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn the_arena_limit_is_applied_on_glibc() {
    assert!(limit_arenas());
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
#[test]
fn other_targets_are_left_alone() {
    assert!(!limit_arenas());
}

#[test]
fn trim_is_harmless_with_live_allocations() {
    let keep: Vec<Vec<u8>> = (0..64).map(|i| vec![i as u8; 4096]).collect();
    trim();
    assert_eq!(keep[63][0], 63);
}

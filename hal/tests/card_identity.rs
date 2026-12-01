// SPDX-License-Identifier: GPL-2.0-or-later
//! Opened-object validation must also cover aliases and non-default card paths.
use oos_hal::update::Card;
use std::path::Path;

#[test]
fn character_devices_and_their_aliases_are_not_test_cards() {
    assert!(Card::open(Path::new("/dev/null"), true).is_err());
    let alias = std::env::temp_dir().join(format!("oos-card-alias-{}", std::process::id()));
    std::os::unix::fs::symlink("/dev/null", &alias).unwrap();
    let result = Card::open(&alias, true);
    std::fs::remove_file(alias).unwrap();
    assert!(result.is_err());
}

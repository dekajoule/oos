// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! How `/bin/oos-wlan` starts wpa_supplicant from the saved networks (docs/wlan.md): its functions run in `sh` against
//! a stand-in for wpa_supplicant, in a folder of its own. Nothing here needs a stick, a radio or a clock.
//! Break it catches: a failed start (stick, driver) that drops the saved networks or the ones saved since the boot; a
//! staging file left by a cut during a save read at the start; a file the parser refuses that stops WLAN for good, or
//! that is replaced on the card before the next save; a saved file that cannot be copied stopping WLAN for good; an
//! earlier refusal in the log taken for this attempt's; a RAM copy with the keys readable by others.

use std::path::{Path, PathBuf};
use std::process::Command;

fn top() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

/// The functions of the supervisor, without its variables and its loop.
fn functions() -> String {
    let rel = "rootfs/initramfs/bin/oos-wlan";
    let s = std::fs::read_to_string(top().join(rel)).unwrap();
    let from = s.find("\nno_networks() {").unwrap_or_else(|| panic!("{}: no no_networks()", rel));
    let to = s.find("\nnet=\n").unwrap_or_else(|| panic!("{}: no main loop", rel));
    s[from..to].to_string()
}

/// The paths the supervisor and oos-ui must agree on.
#[test]
fn the_supervisor_and_oos_ui_use_the_same_files() {
    let s = std::fs::read_to_string(top().join("rootfs/initramfs/bin/oos-wlan")).unwrap();
    let lines: Vec<&str> = s.lines().collect();
    assert!(lines.contains(&format!("CONF={}", oos_hal::wlan::RAM_CONF).as_str()));
    assert!(lines.contains(&format!("DATA={}", oos_hal::wlan::DATA).as_str()));
    assert!(lines.contains(&format!("SAVED=$DATA/{}", oos_hal::wlan::SAVED_CONF).as_str()));
}

#[test]
fn a_failed_start_keeps_the_saved_networks_and_only_a_refused_file_starts_empty() {
    let dir = std::env::temp_dir().join(format!("oos-wlan-start-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = format!("{}\n{}", functions(), SCENARIOS);
    let out = Command::new("sh").args(["-eu", "-c", &script, "wlan-start"]).arg(&dir).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("refused by wpa_supplicant") && stdout.contains("could not copy"), "{}", stdout);
}

/// The stand-in refuses a file with `bad_syntax` as the parser of 2.11 does (its message, exit before the daemon), and
/// fails as a missing driver does while `driver_fails` is set.
const SCENARIOS: &str = r#"
D=$1
DATA=$D/oos
SAVED=$DATA/wlan/wpa_supplicant.conf
CONF=$D/run/oos-wlan/wpa_supplicant.conf
LOG=$D/wpa_supplicant.log
PID=$D/wpa_supplicant.pid
driver_fails=
ip() { :; }
wpa_supplicant() {
    case $(umask) in 0077 | 077) ;; *) echo "umask $(umask)" >> $LOG; return 1 ;; esac
    if grep -q bad_syntax $CONF; then
        echo "Failed to read or parse configuration '$CONF'." >> $LOG
        return 255
    fi
    if [ -n "$driver_fails" ]; then
        echo "Could not read interface wlan0 flags: No such device" >> $LOG
        return 255
    fi
}
boot() { rm -rf $D/run; }
none='ctrl_interface=/run/wpa_supplicant
update_config=1'
two="$none

network={
    ssid=4c61626f72
    key_mgmt=NONE
}

network={
    ssid=47617374
    key_mgmt=NONE
}"
mkdir -p $DATA/wlan

# no data partition: no networks, even with a saved file
printf '%s\n' "$two" > $SAVED
boot; start
[ "$(cat $CONF)" = "$none" ]
mkdir $DATA/setups

# nothing saved yet, or an empty file: no networks, nothing written on the card
rm $SAVED
boot; start
[ "$(cat $CONF)" = "$none" ] && [ ! -e $SAVED ]
: > $SAVED
boot; start
[ "$(cat $CONF)" = "$none" ] && [ ! -s $SAVED ]

# a cut during the last save left part of the staging file: the start reads the whole saved one
printf '%s\n' "$two" > $SAVED
printf 'ctrl_interface=/run/wpa' > $SAVED.new
boot; start
cmp $SAVED $CONF

# the stick or its driver fails at the first start of a boot: the next try has the saved networks
boot
driver_fails=1
if start; then exit 1; fi
cmp $SAVED $CONF
driver_fails=
start
cmp $SAVED $CONF

# networks saved since the boot (SAVE_CONFIG wrote the RAM copy) survive the stick going and a failed start
printf '%s\n# saved since the boot\n' "$two" > $CONF
driver_fails=1
if start; then exit 1; fi
driver_fails=
start
grep -qx '# saved since the boot' $CONF

# an earlier refusal in the log is not this attempt's: a driver failure keeps the networks
boot
echo "Failed to read or parse configuration '$CONF'." >> $LOG
driver_fails=1
if start; then exit 1; fi
cmp $SAVED $CONF
driver_fails=

# the parser refuses the saved file: WLAN starts without networks, the file stays on the card until the next save
printf '%s\nbad_syntax\n' "$none" > $SAVED
boot; start
[ "$(cat $CONF)" = "$none" ]
grep -qx bad_syntax $SAVED

# the saved file cannot be copied (the card fails, /run is full): no networks, nothing left over, the card untouched
printf '%s\n' "$two" > $SAVED
cp() { printf partial > $2; return 1; }
boot; start
unset -f cp
[ "$(cat $CONF)" = "$none" ] && [ ! -e $CONF.new ]
[ "$(cat $SAVED)" = "$two" ]
"#;

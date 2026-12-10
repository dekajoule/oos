// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The boot card's bus timing: what the SD host and the card agreed on, and the most the device tree lets the host
//! offer (docs/boot.md, "The boot card's bus timing"). The parsers are pure; `read` finds the host and reads its
//! `ios` file in debugfs and its device tree node, and the caller brings the kernel log; how each is known is on that
//! page.

use std::path::{Path, PathBuf};

/// A bus timing of an SD card, in the kernel's terms (`MMC_TIMING_*`, include/linux/mmc/host.h).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Timing {
    /// default speed, 3.3 V, up to 25 MHz
    Ds,
    /// high speed, 3.3 V, up to 50 MHz
    Hs,
    Sdr12,
    Sdr25,
    Sdr50,
    Ddr50,
    Sdr104,
}

impl Timing {
    /// The name on the screen and in the remote answer.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ds => "DS",
            Self::Hs => "HS",
            Self::Sdr12 => "SDR12",
            Self::Sdr25 => "SDR25",
            Self::Sdr50 => "SDR50",
            Self::Ddr50 => "DDR50",
            Self::Sdr104 => "SDR104",
        }
    }

    /// The bus's nominal rate in MB/s (DS and SDR12 are both 12.5): whether the card fell back below high speed.
    /// Not which timings a device tree allows, `allowed_by` tells that.
    pub fn rate(self) -> u8 {
        match self {
            Self::Ds | Self::Sdr12 => 12,
            Self::Hs | Self::Sdr25 => 25,
            Self::Sdr50 | Self::Ddr50 => 50,
            Self::Sdr104 => 104,
        }
    }

    /// Its place in the device tree's capability order (`CAPS` from the end): DS 0, HS 1, SDR12 2, SDR25 3, DDR50 4,
    /// SDR50 5, SDR104 6.
    fn capability(self) -> usize {
        CAPS.iter().rev().position(|&(_, t)| t == self).map_or(0, |i| i + 1)
    }

    /// Whether a host whose device tree's maximum (`dt_max`) is `max` can have agreed on this timing. The maximum is
    /// the first property of `CAPS` the node has, so the node lacks every property before it, and the kernel offers no
    /// timing whose property it lacks (`mmc_sd_switch_hs` needs `cap-sd-highspeed`; `sd_update_bus_speed_mode` takes
    /// a UHS-I mode only with its own property or a faster one's, DDR50 only with its own). A timing at or below the
    /// maximum in this order may still be one the node does not list (DDR50 under `sd-uhs-sdr50`): that is not known
    /// from the maximum and counts as allowed. Equal rates do not make two timings alike: under a tree with only
    /// `cap-sd-highspeed`, SDR25 is not allowed although it runs as fast as HS.
    pub fn allowed_by(self, max: Timing) -> bool {
        self.capability() <= max.capability()
    }

    /// The kernel's number of a timing (`timing spec:` in `ios`); the eMMC ones and SD Express are no SD bus timing.
    fn from_kernel(n: u32) -> Option<Self> {
        Some(match n {
            0 => Self::Ds,
            2 => Self::Hs,
            3 => Self::Sdr12,
            4 => Self::Sdr25,
            5 => Self::Sdr50,
            6 => Self::Sdr104,
            7 => Self::Ddr50,
            _ => return None,
        })
    }
}

/// The value of the line `key:` of a debugfs `ios` text (`key:\t\tvalue`), trimmed.
fn field<'a>(ios: &'a str, key: &str) -> Option<&'a str> {
    ios.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':')).map(str::trim)
}

/// The number at the start of the line `key:` of an `ios` text (`2 (sd high-speed)`).
fn number(ios: &str, key: &str) -> Option<u32> {
    field(ios, key)?.split_whitespace().next()?.parse().ok()
}

/// The timing of an `ios` text: the number of its `timing spec:` line (`6 (sd uhs SDR104)`).
pub fn ios_timing(ios: &str) -> Option<Timing> {
    Timing::from_kernel(number(ios, "timing spec")?)
}

/// The card clock of an `ios` text in Hz: `actual clock:` where the host driver reports it, else `clock:`; None when
/// the clock is off.
pub fn ios_clock(ios: &str) -> Option<u64> {
    let hz = |k| field(ios, k)?.strip_suffix("Hz")?.trim().parse::<u64>().ok().filter(|&hz| hz > 0);
    hz("actual clock").or_else(|| hz("clock"))
}

/// The card clock below which the bus is still identifying the card, Hz: the kernel identifies an SD card at 400 kHz
/// (down to 100 kHz, `mmc_rescan_try_freq`) and sets the agreed timing's clock, 25 MHz and more, only afterwards.
pub const IDENTIFICATION_HZ: u64 = 1_000_000;

/// What an `ios` text says of the card now. Its timing only counts with the card powered (`power mode:\t2 (on)`) and
/// clocked: a host that powered the card off keeps `timing spec: 0 (legacy)` and a clock of 0, which is no timing the
/// card agreed on but `Source::Off`. A clock below `IDENTIFICATION_HZ` is the card being identified, still at
/// `timing spec: 0 (legacy)` before any timing is agreed: `Source::Pending` with the clock, not DS. A powered card
/// with a number that is no SD timing is unknown, from `ios`.
pub fn from_ios(ios: &str, max: Option<Timing>) -> Report {
    match ios_clock(ios).filter(|_| number(ios, "power mode") == Some(2)) {
        Some(hz) if hz < IDENTIFICATION_HZ => {
            Report { clock: Some(hz), max, source: Source::Pending, ..Report::UNKNOWN }
        }
        Some(hz) => Report { timing: ios_timing(ios), clock: Some(hz), max, source: Source::Ios },
        None => Report { max, source: Source::Off, ..Report::UNKNOWN },
    }
}

/// Whether a kernel log line is one `log_card` reads: a new card, or a card removed.
pub fn log_card_line(line: &str) -> bool {
    line.contains(" card at address ") || line.trim_end().ends_with(" removed")
}

/// The last card event of a host in the kernel log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogCard {
    /// a new card, with its SD timing; None for an MMC or SDIO card or a speed the log does not name
    Added(Option<Timing>),
    /// `mmc0: card 0001 removed`
    Removed,
}

/// The last card event the kernel log reports on `host`: `mmc0: new ultra high speed SDR104 SDHC card at address
/// 0001` or `mmc0: card 0001 removed`; None when it reports none. The log has no clock.
pub fn log_card(log: &str, host: &str) -> Option<LogCard> {
    let prefix = format!("{}: ", host);
    let speed = log.lines().rev().find_map(|l| {
        let (_, rest) = l.split_once(&prefix)?;
        if rest.starts_with("card ") && rest.trim_end().ends_with(" removed") {
            return Some(None);
        }
        rest.strip_prefix("new ")?.split_once(" card at address ").map(|(speed, _)| Some(speed))
    })?;
    let Some(speed) = speed else { return Some(LogCard::Removed) };
    let words: Vec<&str> = speed.split_whitespace().collect();
    let sd = |(kind, speed): (&&str, &[&str])| {
        if !kind.starts_with("SD") || kind.starts_with("SDIO") {
            return None;
        }
        Some(match speed.join(" ").as_str() {
            "" => Timing::Ds,
            "high speed" => Timing::Hs,
            "ultra high speed SDR12" => Timing::Sdr12,
            "ultra high speed SDR25" => Timing::Sdr25,
            "ultra high speed SDR50" => Timing::Sdr50,
            "ultra high speed DDR50" => Timing::Ddr50,
            "ultra high speed SDR104" => Timing::Sdr104,
            _ => return None,
        })
    };
    Some(LogCard::Added(words.split_last().and_then(sd)))
}

/// What the kernel log says of the card on `host`: its timing (`Source::Log`), `Source::Removed` when the last event
/// is a removal, `Source::Conflict` when the timing is one the device tree's maximum `max` does not let the host offer
/// (`Timing::allowed_by`: the line cannot be this card's), `Source::None` without a line of an SD card.
pub fn from_log(log: &str, host: &str, max: Option<Timing>) -> Report {
    let source = match log_card(log, host) {
        Some(LogCard::Added(Some(t))) if max.is_some_and(|m| !t.allowed_by(m)) => Source::Conflict,
        Some(LogCard::Added(Some(t))) => return Report { timing: Some(t), clock: None, max, source: Source::Log },
        Some(LogCard::Removed) => Source::Removed,
        Some(LogCard::Added(None)) | None => Source::None,
    };
    Report { max, source, ..Report::UNKNOWN }
}

/// The device tree properties of the SD timings (the kernel's `mmc_of_parse`), the most capable first; default speed
/// needs none. The capability order of `Timing::allowed_by`.
const CAPS: [(&str, Timing); 6] = [
    ("sd-uhs-sdr104", Timing::Sdr104),
    ("sd-uhs-sdr50", Timing::Sdr50),
    ("sd-uhs-ddr50", Timing::Ddr50),
    ("sd-uhs-sdr25", Timing::Sdr25),
    ("sd-uhs-sdr12", Timing::Sdr12),
    ("cap-sd-highspeed", Timing::Hs),
];

/// The fastest timing the host's device tree node offers the card, `has` telling whether it has a property: a UHS-I
/// mode, else high speed, else default speed.
pub fn dt_max(has: impl Fn(&str) -> bool) -> Timing {
    CAPS.into_iter().find(|(p, _)| has(p)).map_or(Timing::Ds, |(_, t)| t)
}

/// Where the timing was read, or why there is none: only `Ios` and `Log` name a timing the card agreed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// the host's `ios` file, the card powered and clocked; its timing may still be one that is no SD timing
    Ios,
    /// the kernel log's last new card on the host
    Log,
    /// nothing to read: no host, no `ios` and no line of an SD card in the kernel log, or the log could not be read
    None,
    /// `ios` shows the card powered off or without a clock
    Off,
    /// the kernel log's last card event on the host is a removal
    Removed,
    /// the kernel log names a timing the device tree does not let the host offer
    Conflict,
    /// no timing agreed yet: the kernel log is still being read, or `ios` shows the card being identified (a clock
    /// below `IDENTIFICATION_HZ`, which the report keeps)
    Pending,
}

impl Source {
    /// Its word in the answer of `:SYSTem:CARD?`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ios => "IOS",
            Self::Log => "LOG",
            Self::None => "NONE",
            Self::Off => "OFF",
            Self::Removed => "REMOVED",
            Self::Conflict => "CONFLICT",
            Self::Pending => "PENDING",
        }
    }
}

/// The host whose device is on `controller` (`.../fe320000.mmc/mmc_host/mmc0`): its name and its entry in `hosts`
/// (`/sys/class/mmc_host`).
pub fn host(hosts: &Path, controller: &str) -> Option<(String, PathBuf)> {
    std::fs::read_dir(hosts).ok()?.flatten().find_map(|e| {
        let on = crate::target::on_card_controller(&std::fs::canonicalize(e.path()).ok()?, controller);
        on.then(|| (e.file_name().to_string_lossy().into_owned(), e.path()))
    })
}

/// The boot card now (docs/boot.md, "The boot card's bus timing"): the host on `controller`, its `ios` in `debugfs`
/// when that can be read, else `log` with the host's name and the device tree's maximum (the kernel log's answer).
pub fn read(
    hosts: &Path,
    debugfs: &Path,
    controller: &str,
    log: impl FnOnce(&str, Option<Timing>) -> Report,
) -> Report {
    let Some((name, entry)) = host(hosts, controller) else { return Report::UNKNOWN };
    let node = entry.join("device/of_node");
    let max = node.is_dir().then(|| dt_max(|p| node.join(p).exists()));
    // `ios` is the state now: once it can be read it answers, also with the card off or a timing it does not name,
    // never the log's older card. Without a mounted debugfs the file is not there and the read fails: the kernel log
    // answers
    if let Ok(ios) = std::fs::read_to_string(debugfs.join(&name).join("ios")) {
        return from_ios(&ios, max);
    }
    log(&name, max)
}

/// What OOS reports of the boot card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    /// only with `Source::Ios` or `Source::Log`
    pub timing: Option<Timing>,
    /// Hz, only from `ios` (`Source::Ios`, or `Source::Pending` during the identification)
    pub clock: Option<u64>,
    /// the device tree's maximum
    pub max: Option<Timing>,
    pub source: Source,
}

impl Report {
    pub const UNKNOWN: Report = Report { timing: None, clock: None, max: None, source: Source::None };

    /// Slower than high speed: the card or the host fell back. Below the device tree's maximum but at HS or faster is
    /// no fault: HS is the timing the card is meant to run at, also where the device tree offers UHS-I (docs/boot.md).
    pub fn below_hs(&self) -> bool {
        self.timing.is_some_and(|t| t.rate() < Timing::Hs.rate())
    }

    /// The answer of `:SYSTem:CARD?`: `<timing>,<clock Hz>,<maximum>,<source>`, `UNKN` and 0 for what is not known.
    pub fn answer(&self) -> String {
        let name = |t: Option<Timing>| t.map_or("UNKN", Timing::name);
        format!("{},{},{},{}", name(self.timing), self.clock.unwrap_or(0), name(self.max), self.source.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ios` as the 6.12 kernel writes it (drivers/mmc/core/debugfs.c, `mmc_ios_show`), not taken from a unit.
    const IOS_HS: &str = "clock:\t\t50000000 Hz\nvdd:\t\t21 (3.3 ~ 3.4 V)\nbus mode:\t2 (push-pull)\n\
        chip select:\t0 (don't care)\npower mode:\t2 (on)\nbus width:\t2 (4 bits)\ntiming spec:\t2 (sd high-speed)\n\
        signal voltage:\t0 (3.30 V)\ndriver type:\t0 (driver type B)\n";
    const IOS_SDR104: &str = "clock:\t\t150000000 Hz\nactual clock:\t148500000 Hz\n\
        vdd:\t\t21 (3.3 ~ 3.4 V)\nbus mode:\t2 (push-pull)\nchip select:\t0 (don't care)\npower mode:\t2 (on)\n\
        bus width:\t2 (4 bits)\ntiming spec:\t6 (sd uhs SDR104)\nsignal voltage:\t1 (1.80 V)\n\
        driver type:\t0 (driver type B)\n";
    /// The card powered off (`mmc_power_off` resets the bus state): legacy timing, no clock.
    const IOS_OFF: &str = "clock:\t\t0 Hz\nvdd:\t\t0 (invalid)\nbus mode:\t2 (push-pull)\n\
        chip select:\t0 (don't care)\npower mode:\t0 (off)\nbus width:\t0 (1 bits)\ntiming spec:\t0 (legacy)\n\
        signal voltage:\t0 (3.30 V)\ndriver type:\t0 (driver type B)\n";
    /// A powered card at default speed: legacy timing, 25 MHz.
    const IOS_DS: &str = "clock:\t\t25000000 Hz\nvdd:\t\t21 (3.3 ~ 3.4 V)\nbus mode:\t2 (push-pull)\n\
        chip select:\t0 (don't care)\npower mode:\t2 (on)\nbus width:\t2 (4 bits)\ntiming spec:\t0 (legacy)\n\
        signal voltage:\t0 (3.30 V)\ndriver type:\t0 (driver type B)\n";

    // Break it catches: the timing taken from the name instead of the number, `actual clock` read as `clock`, an
    // eMMC timing reported as an SD one
    #[test]
    fn ios_gives_timing_and_clock() {
        assert_eq!((ios_timing(IOS_HS), ios_clock(IOS_HS)), (Some(Timing::Hs), Some(50_000_000)));
        assert_eq!((ios_timing(IOS_SDR104), ios_clock(IOS_SDR104)), (Some(Timing::Sdr104), Some(148_500_000)));
        assert_eq!(ios_timing("timing spec:\t9 (mmc HS200)\n"), None);
        assert_eq!(ios_clock("clock:\t\t0 Hz\n"), None);
        assert_eq!((ios_timing(""), ios_clock("")), (None, None));
    }

    // Break it catches: a powered-off host's legacy timing reported as DS, a clock of 0 or a power mode other than on
    // taken for a card that runs, a powered card at default speed not reported as DS
    #[test]
    fn ios_names_a_timing_only_for_a_powered_clocked_card() {
        let max = Some(Timing::Hs);
        assert_eq!(from_ios(IOS_OFF, max).answer(), "UNKN,0,HS,OFF");
        assert_eq!(from_ios(IOS_DS, max).answer(), "DS,25000000,HS,IOS");
        assert_eq!(from_ios(IOS_HS, max).answer(), "HS,50000000,HS,IOS");
        // powering up (1), and on with the clock still 0
        assert_eq!(from_ios(&IOS_DS.replace("2 (on)", "1 (up)"), max).source, Source::Off);
        assert_eq!(from_ios(&IOS_DS.replace("25000000 Hz", "0 Hz"), max).source, Source::Off);
        // no power mode line: not shown to be on
        assert_eq!(from_ios("clock:\t\t50000000 Hz\ntiming spec:\t2 (sd high-speed)\n", max).source, Source::Off);
        // powered, but a number that is no SD timing: unknown, with the clock
        assert_eq!(
            from_ios(&IOS_HS.replace("2 (sd high-speed)", "9 (mmc HS200)"), max).answer(),
            "UNKN,50000000,HS,IOS"
        );
    }

    #[test]
    fn the_log_gives_the_last_card_of_the_host() {
        let log = "[    1.9] mmc0: new high speed SDHC card at address 0001\n\
                   [    2.0] mmc1: new HS200 MMC card at address 0001\n\
                   <6>[    9.1] mmc0: new ultra high speed SDR104 SDXC card at address 59b4\n";
        let added = |t| Some(LogCard::Added(Some(t)));
        assert_eq!(log_card(log, "mmc0"), added(Timing::Sdr104));
        assert_eq!(log_card(log.lines().next().unwrap(), "mmc0"), added(Timing::Hs));
        assert_eq!(log_card(log, "mmc1"), Some(LogCard::Added(None)));
        assert_eq!(log_card("mmc0: new SD card at address 0002", "mmc0"), added(Timing::Ds));
        assert_eq!(log_card(log, "mmc2"), None);
        // a removal ends what the log knows; a card added after it counts again
        let removed =
            format!("{}\n[   12.0] mmc0: card 59b4 removed\n[   12.1] mmc1: card 0001 removed", log.trim_end());
        assert_eq!(log_card(&removed, "mmc0"), Some(LogCard::Removed));
        assert_eq!(
            log_card(&format!("{removed}\nmmc0: new high speed SDHC card at address 0002"), "mmc0"),
            added(Timing::Hs)
        );
        assert!(
            removed.lines().all(log_card_line) && !log_card_line("mmc0: error -110 during resume (card was removed?)")
        );
    }

    // Break it catches: a removed card, a line above the device tree's maximum or a log without an SD card reported
    // as a timing, or all three answered alike
    #[test]
    fn the_log_tells_a_timing_from_missing_or_doubtful_evidence() {
        let hs = "[    1.9] mmc0: new high speed SDHC card at address 0001\n";
        let sdr104 = "[    1.9] mmc0: new ultra high speed SDR104 SDHC card at address 0001\n";
        assert_eq!(from_log(hs, "mmc0", Some(Timing::Hs)).answer(), "HS,0,HS,LOG");
        assert_eq!(from_log(sdr104, "mmc0", Some(Timing::Sdr104)).answer(), "SDR104,0,SDR104,LOG");
        assert_eq!(from_log(sdr104, "mmc0", Some(Timing::Hs)).answer(), "UNKN,0,HS,CONFLICT");
        // without the device tree's maximum there is nothing to conflict with
        assert_eq!(from_log(sdr104, "mmc0", None).answer(), "SDR104,0,UNKN,LOG");
        assert_eq!(
            from_log(&format!("{hs}mmc0: card 0001 removed\n"), "mmc0", Some(Timing::Hs)).answer(),
            "UNKN,0,HS,REMOVED"
        );
        assert_eq!(
            from_log("mmc0: new HS200 MMC card at address 0001", "mmc0", Some(Timing::Hs)).answer(),
            "UNKN,0,HS,NONE"
        );
        assert_eq!(from_log("", "mmc0", Some(Timing::Hs)).answer(), "UNKN,0,HS,NONE");
    }

    // Break it catches: timings compared by their rate, so a UHS-I line under a tree without UHS-I (SDR25 under HS,
    // SDR12 under DS) passes as the card's timing; DDR50 taken under SDR25, SDR50 under DDR50
    #[test]
    fn a_log_timing_the_device_tree_does_not_offer_is_a_conflict() {
        let line = |t: &str| format!("[    1.9] mmc0: new {t}SDHC card at address 0001\n");
        let answer = |t: &str, max| from_log(&line(t), "mmc0", Some(max)).answer();
        // the equal-rate pairs: allowed one way, not the other
        assert_eq!(answer("ultra high speed SDR25 ", Timing::Hs), "UNKN,0,HS,CONFLICT");
        assert_eq!(answer("high speed ", Timing::Sdr25), "HS,0,SDR25,LOG");
        assert_eq!(answer("ultra high speed SDR12 ", Timing::Ds), "UNKN,0,DS,CONFLICT");
        assert_eq!(answer("", Timing::Sdr12), "DS,0,SDR12,LOG");
        assert_eq!(answer("ultra high speed DDR50 ", Timing::Sdr25), "UNKN,0,SDR25,CONFLICT");
        assert_eq!(answer("ultra high speed SDR50 ", Timing::Ddr50), "UNKN,0,DDR50,CONFLICT");
        assert_eq!(answer("ultra high speed SDR12 ", Timing::Hs), "UNKN,0,HS,CONFLICT");
        // the order is that of the properties: every timing at or below the maximum, none above it
        let all = [Timing::Ds, Timing::Hs, Timing::Sdr12, Timing::Sdr25, Timing::Ddr50, Timing::Sdr50, Timing::Sdr104];
        for (i, max) in all.iter().enumerate() {
            for (j, t) in all.iter().enumerate() {
                assert_eq!(t.allowed_by(*max), j <= i, "{} under {}", t.name(), max.name());
            }
        }
    }

    // Break it catches: the identification clock (400 kHz, legacy timing) reported as DS, its clock dropped, a slow
    // but agreed clock taken for the identification
    #[test]
    fn a_card_being_identified_has_no_timing_yet() {
        let max = Some(Timing::Hs);
        let at = |hz: &str| from_ios(&IOS_DS.replace("25000000 Hz", hz), max).answer();
        assert_eq!(at("400000 Hz"), "UNKN,400000,HS,PENDING");
        assert_eq!(at("100000 Hz"), "UNKN,100000,HS,PENDING");
        assert_eq!(at("999999 Hz"), "UNKN,999999,HS,PENDING");
        assert_eq!(at("1000000 Hz"), "DS,1000000,HS,IOS");
        // the host's own clock counts where it reports one
        let actual = IOS_SDR104.replace("148500000 Hz", "400000 Hz");
        assert_eq!(from_ios(&actual, Some(Timing::Sdr104)).answer(), "UNKN,400000,SDR104,PENDING");
        assert!(!from_ios(&IOS_DS.replace("25000000 Hz", "400000 Hz"), max).below_hs());
    }

    #[test]
    fn the_device_tree_gives_the_most_and_the_answer_says_all() {
        assert_eq!(dt_max(|p| p == "cap-sd-highspeed"), Timing::Hs);
        assert_eq!(dt_max(|p| ["cap-sd-highspeed", "sd-uhs-sdr50", "sd-uhs-sdr104"].contains(&p)), Timing::Sdr104);
        assert_eq!(dt_max(|_| false), Timing::Ds);
        let r =
            Report { timing: Some(Timing::Hs), clock: Some(50_000_000), max: Some(Timing::Sdr104), ..Report::UNKNOWN };
        assert_eq!(Report { source: Source::Ios, ..r }.answer(), "HS,50000000,SDR104,IOS");
        assert_eq!(Report::UNKNOWN.answer(), "UNKN,0,UNKN,NONE");
        assert_eq!(Report { source: Source::Pending, ..Report::UNKNOWN }.answer(), "UNKN,0,UNKN,PENDING");
    }

    // Break it catches: HS below a UHS-I maximum taken for a fallback, DS or SDR12 not
    #[test]
    fn only_a_timing_below_high_speed_is_a_fallback() {
        let at = |t| Report { timing: Some(t), max: Some(Timing::Sdr104), ..Report::UNKNOWN };
        assert!(!at(Timing::Hs).below_hs() && !at(Timing::Sdr25).below_hs() && !at(Timing::Sdr104).below_hs());
        assert!(at(Timing::Ds).below_hs() && at(Timing::Sdr12).below_hs());
        assert!(!Report::UNKNOWN.below_hs());
    }
}

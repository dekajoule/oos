// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The boot card's bus timing: what the SD host and the card agreed on, and the most the device tree lets the host
//! offer (docs/boot.md, "The boot card's bus timing"). Pure: the caller reads the texts (the host's `ios` file in
//! debugfs, the kernel log, the host's device tree node); how each is known is on that page.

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

    /// The bus's nominal rate in MB/s, to compare two timings (DS and SDR12 are both 12.5).
    pub fn rate(self) -> u8 {
        match self {
            Self::Ds | Self::Sdr12 => 12,
            Self::Hs | Self::Sdr25 => 25,
            Self::Sdr50 | Self::Ddr50 => 50,
            Self::Sdr104 => 104,
        }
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

/// The timing of an `ios` text: the number of its `timing spec:` line (`6 (sd uhs SDR104)`).
pub fn ios_timing(ios: &str) -> Option<Timing> {
    Timing::from_kernel(field(ios, "timing spec")?.split_whitespace().next()?.parse().ok()?)
}

/// The card clock of an `ios` text in Hz: `actual clock:` where the host driver reports it, else `clock:`; None when
/// the clock is off.
pub fn ios_clock(ios: &str) -> Option<u64> {
    let hz = |k| field(ios, k)?.strip_suffix("Hz")?.trim().parse::<u64>().ok().filter(|&hz| hz > 0);
    hz("actual clock").or_else(|| hz("clock"))
}

/// Whether a kernel log line is one `log_timing` reads: a new card, or a card removed.
pub fn log_card_line(line: &str) -> bool {
    line.contains(" card at address ") || line.trim_end().ends_with(" removed")
}

/// The timing of the last card the kernel log reports on `host` (`mmc0: new ultra high speed SDR104 SDHC card at
/// address 0001`); the log has no clock. None when it reports none, an MMC or SDIO card, or when its last card event
/// on the host is a removal (`mmc0: card 0001 removed`).
pub fn log_timing(log: &str, host: &str) -> Option<Timing> {
    let prefix = format!("{}: ", host);
    let speed = log.lines().rev().find_map(|l| {
        let (_, rest) = l.split_once(&prefix)?;
        if rest.starts_with("card ") && rest.trim_end().ends_with(" removed") {
            return Some(None);
        }
        rest.strip_prefix("new ")?.split_once(" card at address ").map(|(speed, _)| Some(speed))
    })??;
    let words: Vec<&str> = speed.split_whitespace().collect();
    let (kind, speed) = words.split_last()?;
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
}

/// The fastest timing the host's device tree node offers the card, `has` telling whether it has a property (the
/// kernel's `mmc_of_parse`): a UHS-I mode, else high speed, else default speed.
pub fn dt_max(has: impl Fn(&str) -> bool) -> Timing {
    [
        ("sd-uhs-sdr104", Timing::Sdr104),
        ("sd-uhs-sdr50", Timing::Sdr50),
        ("sd-uhs-ddr50", Timing::Ddr50),
        ("sd-uhs-sdr25", Timing::Sdr25),
        ("sd-uhs-sdr12", Timing::Sdr12),
        ("cap-sd-highspeed", Timing::Hs),
    ]
    .into_iter()
    .find(|(p, _)| has(p))
    .map_or(Timing::Ds, |(_, t)| t)
}

/// Where the timing was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Ios,
    Log,
    None,
}

/// What OOS reports of the boot card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    pub timing: Option<Timing>,
    /// Hz, only from `ios`
    pub clock: Option<u64>,
    /// the device tree's maximum
    pub max: Option<Timing>,
    pub source: Source,
}

impl Report {
    pub const UNKNOWN: Report = Report { timing: None, clock: None, max: None, source: Source::None };

    /// Slower than the device tree allows: the card or the host fell back.
    pub fn below_max(&self) -> bool {
        matches!((self.timing, self.max), (Some(t), Some(m)) if t.rate() < m.rate())
    }

    /// The answer of `:SYSTem:CARD?`: `<timing>,<clock Hz>,<maximum>,<source>`, `UNKN` and 0 for what is not known.
    pub fn answer(&self) -> String {
        let name = |t: Option<Timing>| t.map_or("UNKN", Timing::name);
        let source = match self.source {
            Source::Ios => "IOS",
            Source::Log => "LOG",
            Source::None => "NONE",
        };
        format!("{},{},{},{}", name(self.timing), self.clock.unwrap_or(0), name(self.max), source)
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

    #[test]
    fn the_log_gives_the_last_card_of_the_host() {
        let log = "[    1.9] mmc0: new high speed SDHC card at address 0001\n\
                   [    2.0] mmc1: new HS200 MMC card at address 0001\n\
                   <6>[    9.1] mmc0: new ultra high speed SDR104 SDXC card at address 59b4\n";
        assert_eq!(log_timing(log, "mmc0"), Some(Timing::Sdr104));
        assert_eq!(log_timing(log.lines().next().unwrap(), "mmc0"), Some(Timing::Hs));
        assert_eq!(log_timing(log, "mmc1"), None);
        assert_eq!(log_timing("mmc0: new SD card at address 0002", "mmc0"), Some(Timing::Ds));
        assert_eq!(log_timing(log, "mmc2"), None);
        // a removal ends what the log knows; a card added after it counts again
        let removed =
            format!("{}\n[   12.0] mmc0: card 59b4 removed\n[   12.1] mmc1: card 0001 removed", log.trim_end());
        assert_eq!(log_timing(&removed, "mmc0"), None);
        assert_eq!(
            log_timing(&format!("{removed}\nmmc0: new high speed SDHC card at address 0002"), "mmc0"),
            Some(Timing::Hs)
        );
        assert!(
            removed.lines().all(log_card_line) && !log_card_line("mmc0: error -110 during resume (card was removed?)")
        );
    }

    #[test]
    fn the_device_tree_gives_the_most_and_the_answer_says_all() {
        assert_eq!(dt_max(|p| p == "cap-sd-highspeed"), Timing::Hs);
        assert_eq!(dt_max(|p| ["cap-sd-highspeed", "sd-uhs-sdr50", "sd-uhs-sdr104"].contains(&p)), Timing::Sdr104);
        assert_eq!(dt_max(|_| false), Timing::Ds);
        let r =
            Report { timing: Some(Timing::Hs), clock: Some(50_000_000), max: Some(Timing::Sdr104), ..Report::UNKNOWN };
        assert_eq!(Report { source: Source::Ios, ..r }.answer(), "HS,50000000,SDR104,IOS");
        assert!(r.below_max() && !Report { max: Some(Timing::Sdr25), ..r }.below_max());
        assert_eq!(Report::UNKNOWN.answer(), "UNKN,0,UNKN,NONE");
    }
}

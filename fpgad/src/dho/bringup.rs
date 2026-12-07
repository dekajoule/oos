// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The bring-up steps of `cold-boot` and `fpga-boot`: the xdma.ko parameters, PCIe host and xdma up and down,
//! and the start-up self-test of the calibration files and the temperatures. A new step of the bring-up goes
//! here.

#[cfg(target_os = "linux")]
use oos_hal::dho::afe;

/// Parameters of xdma.ko without `xdma.params`: DMA completion by MSI, as the stock system loads it. `interrupt_mode=1`
/// names MSI, so the driver's automatic choice never comes into play; a start by kexec and an endpoint without an MSI
/// capability poll instead (`XDMA_POLL`, `xdma_params_for_start`, `xdma_params_for_endpoint`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const XDMA_DEFAULT: &str = "poll_mode=0 interrupt_mode=1";

/// DMA completion by polling the write-back word: a start by kexec, and an endpoint whose interrupts would be legacy
/// INTx.
#[cfg(any(target_os = "linux", test))]
const XDMA_POLL: &str = "poll_mode=1";

/// The xdma.ko parameters of `xdma.params` in the system settings (`oos-conf`; None or empty = `XDMA_DEFAULT`), with
/// `c2h_timeout=1` unless they set it. Only `poll_mode=0|1`, `interrupt_mode=0..3` (0 auto, 1 MSI,
/// 2 legacy INTx, 3 MSI-X), `c2h_timeout=1..10` and `h2c_timeout=1..10` (seconds), each at most once: the line goes to
/// `insmod` through a shell.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) fn xdma_params(v: Option<&str>) -> Result<String, String> {
    let v = v.map(str::trim).unwrap_or("");
    let mut words: Vec<&str> = if v.is_empty() { XDMA_DEFAULT } else { v }.split_whitespace().collect();
    let mut seen = Vec::new();
    for w in &words {
        let (key, value) = w.split_once('=').unwrap_or((w, ""));
        let seconds = |v: &str| matches!(v, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "10");
        let ok = match key {
            "poll_mode" => matches!(value, "0" | "1"),
            "interrupt_mode" => matches!(value, "0" | "1" | "2" | "3"),
            "c2h_timeout" | "h2c_timeout" => seconds(value),
            _ => false,
        };
        if !ok || seen.contains(&key) {
            return Err(format!(
                "xdma.params: {:?} is not allowed (poll_mode=0|1, interrupt_mode=0..3, c2h_timeout and h2c_timeout \
                 1..10, each once)",
                w
            ));
        }
        seen.push(key);
    }
    // a read the FPGA does not finish ends after 1 s with ETIMEDOUT instead of the driver's 10 s, and the acquisition
    // recovers (`hw::dmafault` of oos-ui)
    if !seen.contains(&"c2h_timeout") {
        words.push("c2h_timeout=1");
    }
    Ok(words.join(" "))
}

/// `xdma_params`, or, for a value that is not allowed, the parameters without `xdma.params` (said on stderr): the C2H
/// timeout of 1 s stays either way, as in the shell's loader (`oos-fpga-up`).
#[cfg(any(target_os = "linux", test))]
pub(super) fn xdma_params_or_default(v: Option<&str>) -> String {
    xdma_params(v).unwrap_or_else(|e| {
        let d = xdma_params(None).unwrap_or_else(|_| XDMA_DEFAULT.into());
        eprintln!("oos-fpgad: {}; loading xdma with {}", e, d);
        d
    })
}

/// Is this a start by kexec? Any `oos.kexec=` word on the kernel command line, also one the install start does not
/// take: the guard of `xdma_params_for_start` holds for every kernel started by kexec, not only for the install.
#[cfg(any(target_os = "linux", test))]
pub(super) fn kexec_start(cmdline: &str) -> bool {
    cmdline.split_whitespace().any(|w| w.starts_with(oos_hal::update::kexec::KEY))
}

/// The xdma.ko parameters of this start: `xdma_params_or_default` of the setting, except in a start by kexec, which
/// polls whatever the setting says: `poll_mode=1` and the setting's timeouts, its `poll_mode` and `interrupt_mode`
/// left out. In a kernel started by kexec the MSI completions did not arrive: every C2H read timed out (fork, DHO804;
/// suspected cause the interrupt translation tables the GICv3 keeps across kexec, docs/update.md). The override is
/// said on stderr.
#[cfg(any(target_os = "linux", test))]
pub(super) fn xdma_params_for_start(v: Option<&str>, kexec: bool) -> String {
    let p = xdma_params_or_default(v);
    if !kexec {
        return p;
    }
    let k = polling(&p);
    if k != p {
        eprintln!("oos-fpgad: started by kexec, MSI does not arrive here: loading xdma with {} instead of {}", k, p);
    }
    k
}

/// `p` with polling completion: `poll_mode=1` and the timeouts of `p`, its `poll_mode` and `interrupt_mode` left out.
#[cfg(any(target_os = "linux", test))]
fn polling(p: &str) -> String {
    let keep = p.split_whitespace().filter(|w| !w.starts_with("poll_mode=") && !w.starts_with("interrupt_mode="));
    std::iter::once(XDMA_POLL).chain(keep).collect::<Vec<_>>().join(" ")
}

/// How xdma.ko completes a DMA transfer with these parameters on an endpoint with these capabilities: the choice of
/// the driver's `enable_msi_msix` (interrupt mode 0 = MSI-X if the endpoint has it, else MSI if it has it; 1 = MSI;
/// 3 = MSI-X; anything not available, and 2, = legacy INTx).
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Completion {
    Poll,
    MsiX,
    Msi,
    Intx,
}

/// The completion xdma.ko chooses with parameters `p` on an endpoint with `caps` (`Completion`).
#[cfg(any(target_os = "linux", test))]
pub(super) fn completion(p: &str, caps: Caps) -> Completion {
    let word = |k: &str| p.split_whitespace().find_map(|w| w.strip_prefix(k)).unwrap_or("0");
    let mode = word("interrupt_mode=");
    match (word("poll_mode="), mode) {
        ("1", _) => Completion::Poll,
        (_, "0" | "3") if caps.msix => Completion::MsiX,
        (_, "0" | "1") if caps.msi => Completion::Msi,
        _ => Completion::Intx,
    }
}

/// The interrupt capabilities of a PCI endpoint, from its configuration space.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Caps {
    pub msi: bool,
    pub msix: bool,
}

/// The MSI (ID 0x05) and MSI-X (ID 0x11) capabilities in the capability list of a configuration space (status 0x06
/// bit 4 = there is a list, its first entry at 0x34; each entry: ID, next pointer). A list that runs past `config`
/// or loops ends the walk; a space shorter than the header has neither.
#[cfg(any(target_os = "linux", test))]
pub(super) fn caps(config: &[u8]) -> Caps {
    let mut c = Caps::default();
    if config.len() < 0x40 || config[0x06] & 0x10 == 0 {
        return c;
    }
    let mut at = (config[0x34] & 0xfc) as usize;
    for _ in 0..48 {
        if at < 0x40 || at + 1 >= config.len() {
            break;
        }
        match config[at] {
            0x05 => c.msi = true,
            0x11 => c.msix = true,
            _ => {}
        }
        at = (config[at + 1] & 0xfc) as usize;
    }
    c
}

/// The xdma.ko parameters for the endpoint with configuration space `config` (None: it could not be read):
/// `xdma_params_for_start`'s, except that interrupt completion the endpoint could only give as legacy INTx polls
/// instead. INTx flooded one core and timed out C2H reads, and the warm restart after it panicked (fpga-boot.md);
/// only `interrupt_mode=2` named in `xdma.params` still selects it. The override is said on stderr.
#[cfg(any(target_os = "linux", test))]
pub(super) fn xdma_params_for_endpoint(p: String, config: Option<&[u8]>) -> String {
    let asked = p.split_whitespace().any(|w| w == "interrupt_mode=2");
    if asked || completion(&p, config.map(caps).unwrap_or_default()) != Completion::Intx {
        return p;
    }
    let k = polling(&p);
    eprintln!("oos-fpgad: the FPGA endpoint has no MSI here: loading xdma with {} instead of {}", k, p);
    k
}

/// PCIe host + xdma bring-up with retries (the loop of oos-fpga-up, without the FPGA boot), then BAR1. The device and
/// the xdma nodes are polled every 20 ms instead of the fixed 2 s / 1 s sleeps of oos-fpga-up (`insmod` returns once
/// the driver probed, so a link that is up shows at once).
#[cfg(target_os = "linux")]
pub(super) fn pcie_up() -> std::io::Result<oos_hal::dho::bus::Bar1> {
    let sh = |c: &str| std::process::Command::new("sh").arg("-c").arg(c).status().map(|s| s.success()).unwrap_or(false);
    let poll = |cond: &dyn Fn() -> bool, ms: u64| {
        let t = std::time::Instant::now();
        while !cond() {
            if t.elapsed().as_millis() as u64 >= ms {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        true
    };
    let dev = || std::path::Path::new("/sys/bus/pci/devices/0000:01:00.0").exists();
    let m = "/lib/modules/$(uname -r)";
    if !sh("lsmod | grep -q '^xdma '") {
        for _ in 0..6 {
            sh(&format!("insmod {}/kernel/drivers/pci/controller/pcierockchiphost.ko 2>/dev/null", m));
            if poll(&dev, 2000) {
                break;
            }
            sh("rmmod pcierockchiphost 2>/dev/null");
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        if !dev() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "FPGA did not appear on PCIe"));
        }
        let conf = std::process::Command::new("/bin/oos-conf")
            .arg("xdma.params")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
        let kexec = kexec_start(&oos_hal::update::kexec::running_cmdline());
        let config = std::fs::read("/sys/bus/pci/devices/0000:01:00.0/config").ok();
        let params = xdma_params_for_endpoint(xdma_params_for_start(conf.as_deref(), kexec), config.as_deref());
        eprintln!("oos-fpgad: insmod xdma.ko {}", params);
        if !sh(&format!("insmod {}/updates/xdma.ko {}", m, params)) {
            return Err(std::io::Error::other("insmod xdma failed"));
        }
        let nodes = || ["/dev/xdma0_bypass", "/dev/xdma0_c2h_0"].iter().all(|n| std::path::Path::new(n).exists());
        if !poll(&nodes, 3000) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "xdma loaded, but /dev/xdma0_* did not appear",
            ));
        }
    }
    oos_hal::dho::bus::Bar1::open()
}

/// Unloads xdma and the PCIe host driver, the step before the BOOT command is sent again (`io::power_on`): the FPGA
/// must not reconfigure behind a bound endpoint. An error, with what `rmmod` said, if either module is still loaded
/// afterwards.
#[cfg(target_os = "linux")]
pub(super) fn pcie_down() -> std::io::Result<()> {
    let run = |c: &str| std::process::Command::new("sh").arg("-c").arg(c).output().ok();
    let said: Vec<String> = ["rmmod xdma 2>&1", "rmmod pcierockchiphost 2>&1"]
        .iter()
        .filter_map(|c| run(c))
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    if run("lsmod | grep -qE '^(xdma|pcierockchiphost) '").map(|o| o.status.success()).unwrap_or(false) {
        return Err(std::io::Error::other(format!(
            "xdma or the PCIe host driver is still loaded after rmmod ({})",
            said.join("; ")
        )));
    }
    Ok(())
}

/// Uptime of the BOOT command sent by `oos-fpgad fpga-boot`.
#[cfg(target_os = "linux")]
pub(super) const BOOTED_FILE: &str = "/tmp/oos-fpga-booted";

/// Start-up self-test: every calibration file OOS reads is there with a good CRC (a missing one only warns: the
/// scope runs on defaults, less accurate).
#[cfg(target_os = "linux")]
pub(super) fn check_cal(cal: &oos_hal::dho::boot::CalFiles, dir: &str, say: &dyn Fn(&str, &str, &str)) {
    const STAGE: &str = "Calibration data";
    say("run", STAGE, "");
    let mut missing = Vec::new();
    if cal.adc.is_none() {
        missing.push("cal_adc.hex");
    }
    if cal.ddr.is_none() {
        missing.push("cal_ddr.hex");
    }
    if afe::Cal::load_from(dir).is_err() {
        missing.push("vertical");
    }
    // only units with a generator have cal_afg.hex (the DHO800 and the DHO900 without "S" never had one)
    if oos_hal::model::platform().caps.has_gen() && oos_hal::dho::afg::Cal::load(dir).is_none() {
        missing.push("cal_afg.hex");
    }
    if missing.is_empty() {
        say("ok", STAGE, "all files read, CRC ok");
    } else {
        say("warn", STAGE, &format!("missing or damaged: {}", missing.join(", ")));
    }
}

#[cfg(target_os = "linux")]
pub(super) fn bar_for_temps() -> Option<oos_hal::dho::bus::Bar1> {
    oos_hal::dho::bus::Bar1::open().ok()
}

/// Start-up self-test: SoC and FPGA temperatures below the guard's limits (`board::is_hot`).
#[cfg(target_os = "linux")]
pub(super) fn check_temps(bar: &mut Option<oos_hal::dho::bus::Bar1>, say: &dyn Fn(&str, &str, &str)) {
    use oos_hal::dho::board;
    const STAGE: &str = "Temperatures";
    say("run", STAGE, "");
    let zones = board::thermal_zones(std::path::Path::new("/sys/class/thermal"));
    let fpga = bar.as_mut().and_then(|b| board::read_xadc(b)).map(|x| x.0);
    let soc = zones.iter().map(|z| z.temp).fold(f32::NAN, f32::max);
    // 0x1438 reads 0 on the DHO924S, under stock as well: no reading is no fault
    let txt = format!("SoC {:.0} C{}", soc, fpga.map_or(String::new(), |t| format!(", FPGA {:.0} C", t)));
    if board::is_hot(&zones, fpga) {
        say("warn", STAGE, &txt);
    } else {
        say("ok", STAGE, &txt);
    }
}

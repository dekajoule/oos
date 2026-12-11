// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! What the screen knows for the problem report (ADR 0120, docs/report.md): the words of this unit that never go
//! into one. `cmd::report` puts the report together, `crate::report` (oos-system) redacts and packs it.

use super::*;

/// The pages that show what identifies the unit: its addresses and names, the WLAN networks, the SSH login and host
/// key, the time server. `the_pages_that_show_identity_are_listed` finds a page that shows them and is not here.
const IDENTITY_PAGES: [MenuId; 5] = [MenuId::Network, MenuId::Remote, MenuId::Ssh, MenuId::Bluetooth, MenuId::Time];

/// What a picture of the screen may show that the redaction of the report's lines does not reach.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shown {
    /// a page or a dialog that shows what identifies the unit (`Ui::screen_shows_identity`)
    pub identity: bool,
    /// the address in the top bar: System > Network > Show address was on
    pub addr: bool,
}

impl Shown {
    /// What either picture may show.
    pub fn or(self, o: Shown) -> Shown {
        Shown { identity: self.identity || o.identity, addr: self.addr || o.addr }
    }
}

/// The problem report on the screen's side of the remote services: what the picture in the canvas they read shows,
/// and the report gathered last, for `cmd::report::recent`.
#[derive(Default)]
pub struct Reports {
    /// what the picture in the canvas of the main loop shows: set where a frame's picture lands in it (`Ui::render`,
    /// on the GPU its read-back in main.rs), which may be some steps before the state of the screen now
    pub canvas: Shown,
    /// the report without a picture gathered last, and when
    pub last: Option<(std::time::Instant, crate::report::Report)>,
}

impl Ui {
    /// What a picture drawn of the screen as it is now may show.
    pub fn shown(&self) -> Shown {
        Shown { identity: self.screen_shows_identity(), addr: self.sys.show_addr }
    }

    /// The screen may show what identifies the unit: one of `IDENTITY_PAGES` is open, or a dialog (System info, About,
    /// the SSH password, a list) or the WLAN keyboard. A report then leaves its screenshot out.
    pub fn screen_shows_identity(&self) -> bool {
        self.dialog.is_some()
            || self.wlan.osk.is_some()
            || (self.menu_open && IDENTITY_PAGES.contains(&self.menu_root()))
    }

    /// The words of this unit that are private wherever they stand: its serial number and MAC address (also without
    /// separators), its names on the network, its addresses, the WLAN networks it knows and sees with their addresses,
    /// and the SSH password.
    pub fn private_words(&self) -> Vec<String> {
        let p = oos_hal::model::platform();
        let mut v: Vec<String> = p.serial.iter().cloned().collect();
        for m in p.mac.iter().chain(std::iter::once(&self.wlan.link.status.mac)) {
            v.extend([m.clone(), m.replace(':', "-"), m.replace(':', "")]);
        }
        v.push(self.net_name());
        v.extend(std::fs::read_to_string("/proc/sys/kernel/hostname").ok().map(|h| h.trim().to_string()));
        v.push(self.net.addr.clone());
        v.extend(self.net.ifs.iter().map(|i| i.1.clone()));
        let st = &self.wlan.link.status;
        v.push(st.ip.clone());
        let ssids = self.wlan.link.saved.iter().map(|s| &s.ssid).chain(self.wlan.nets.iter().map(|n| &n.ssid));
        for s in ssids.chain(std::iter::once(&st.ssid)) {
            v.extend([String::from_utf8_lossy(s).into_owned(), oos_hal::wlan::name(s)]);
        }
        v.extend(self.ssh.dir.as_deref().and_then(crate::ssh::password));
        // the time server and zone say where the scope is; `dhcp` is the setting's word, not a name
        let (sys, dhcp) = (&self.sys, crate::sysconf::DHCP);
        v.extend([&sys.ntp_server, &sys.tz, &sys.tz_fallback].into_iter().filter(|w| *w != dhcp).cloned());
        for i in crate::sysconf::DHCP_IFACES {
            for f in [crate::sysconf::DHCP_NTP_FILE, crate::sysconf::DHCP_TZ_FILE] {
                let t = std::fs::read_to_string(format!("{}{}", f, i)).unwrap_or_default();
                v.extend(t.split_whitespace().map(String::from));
            }
        }
        v.retain(|w| !w.trim().is_empty());
        v
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_private_words_name_the_network_and_the_wlan() {
        let mut u = crate::ui::testkit::demo_ui();
        u.net.addr = "198.51.100.23".into();
        u.net.ifs = vec![("wlan0".into(), "198.51.100.24".into())];
        u.wlan.link.saved = vec![oos_hal::wlan::Saved {
            id: 0,
            ssid: b"Home Office Net".to_vec(),
            temp_disabled: false,
            disabled: false,
        }];
        u.wlan.link.status.mac = "aa:bb:cc:01:02:03".into();
        let w = u.private_words();
        for want in
            ["198.51.100.23", "198.51.100.24", "Home Office Net", "aa:bb:cc:01:02:03", "aabbcc010203", &u.net_name()]
        {
            assert!(w.iter().any(|x| x == want), "{} missing in {:?}", want, w);
        }
        assert!(w.iter().all(|x| !x.is_empty()));
    }

    /// Every page, with addresses, names, a WLAN network and a time server set: a page whose title, rows, values or
    /// options show one of them is in `IDENTITY_PAGES`.
    #[test]
    fn the_pages_that_show_identity_are_listed() {
        let words = ["198.51.100", "lab-scope-3", "time.example.org", "Home Office Net"];
        for m in super::super::pages::every_kind() {
            let mut u = crate::ui::testkit::demo_ui();
            u.net.addr = "198.51.100.23".into();
            u.net.ifs = vec![("eth0".into(), "198.51.100.23".into())];
            u.sys.net_name = "lab-scope-3".into();
            u.sys.ntp_server = "time.example.org".into();
            u.sys.set_net_allow(Some("198.51.100.0/24"));
            let ssid = b"Home Office Net".to_vec();
            u.wlan.link.saved = vec![oos_hal::wlan::Saved { id: 0, ssid, temp_disabled: false, disabled: false }];
            u.open_menu(m);
            let mut text = u.menu_title(m);
            for it in u.items(m) {
                text.push_str(&format!(" {} {} {}", u.item_label(it), u.value(it), u.options(it).join(" ")));
            }
            if words.iter().any(|w| text.contains(w)) {
                assert!(u.screen_shows_identity(), "{:?} shows an address or a name: {}", m, text);
            }
        }
        let mut u = crate::ui::testkit::demo_ui();
        assert!(!u.screen_shows_identity());
        u.dialog = Some(vec!["System info".into()]);
        assert!(u.screen_shows_identity(), "a dialog may be System info");
    }
}

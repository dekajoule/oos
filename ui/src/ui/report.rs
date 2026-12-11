// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! Report a problem (ADR 0120, docs/report.md): the entry of the start menu, its page with what the report holds, and
//! saving it on a USB stick or on the card (`/oos/reports`, the last `KEEP_MAX`); and the words of this unit that
//! never go into a report. `cmd::report` puts the report together, `crate::report` (oos-system) redacts and packs it;
//! the main loop makes it of the picture after the menu closed and hands it to `report_made`.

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

/// Reports kept on the card at most, and their bytes in all: the oldest go first, never the one just saved.
pub(super) const KEEP_MAX: usize = 5;
pub(super) const KEEP_BYTES: u64 = 8 << 20;

/// The page's state (ADR 0062): the report made for it, until the page closes; where the card keeps reports and
/// where the stick's folder is (the tests point both at a scratch folder).
pub(super) struct ReportUi {
    pub made: Option<crate::report::Report>,
    pub keep_dir: std::path::PathBuf,
    pub stick_dir: std::path::PathBuf,
}

impl Default for ReportUi {
    fn default() -> Self {
        ReportUi { made: None, keep_dir: KEEP_DIR.into(), stick_dir: crate::store::USB_DIR.into() }
    }
}

/// Where the card keeps reports (ADR 0009: inside /oos).
pub(super) const KEEP_DIR: &str = "/oos/reports";

impl Ui {
    /// The report the main loop made of the picture after Report a problem: the page opens with what it holds.
    pub fn report_made(&mut self, r: crate::report::Report) {
        self.report.made = Some(r);
        self.open_menu(MenuId::Report);
        self.parent = Some(MenuId::Main);
        self.dialog = Some(self.report_lines());
    }

    /// Per frame: the report goes once its page is closed.
    pub(super) fn report_poll(&mut self) {
        if self.report.made.is_some() && !(self.menu_open && self.menu == MenuId::Report) {
            self.report.made = None;
        }
    }

    pub(super) fn report_items(&self) -> Vec<Item> {
        vec![Item::RepContents, Item::RepShow, Item::RepStick, Item::RepKeep, Item::RepTakenOut, Item::RepSendTo]
    }

    pub(super) fn report_kind(it: Item) -> Option<Kind> {
        matches!(it, Item::ReportAct | Item::RepShow | Item::RepStick | Item::RepKeep).then_some(Kind::Action)
    }

    pub(super) fn report_text(it: Item) -> bool {
        matches!(it, Item::RepContents | Item::RepTakenOut | Item::RepSendTo)
    }

    pub(super) fn report_label(it: Item) -> Option<&'static str> {
        Some(match it {
            Item::ReportAct => "Report a problem",
            Item::RepContents => "Contents",
            Item::RepShow => "Show contents",
            Item::RepStick => "Save on USB stick",
            Item::RepKeep => "Keep on the scope",
            Item::RepTakenOut => "Taken out",
            Item::RepSendTo => "Send to",
            _ => return None,
        })
    }

    pub(super) fn report_value(&self, it: Item) -> Option<String> {
        Some(match it {
            Item::RepContents => match &self.report.made {
                Some(r) => {
                    let p = r.preview();
                    format!("{} parts, {}", p.len(), si_short(p.iter().map(|x| x.1).sum::<usize>() as f64, "B"))
                }
                None => "none".into(),
            },
            Item::RepTakenOut => "text: serials, addresses, keys".into(),
            Item::RepSendTo => "github.com/dekajoule/oos".into(),
            _ => return None,
        })
    }

    pub(super) fn report_activate(&mut self, it: Item) -> bool {
        match it {
            Item::ReportAct => {
                // like a screenshot: the picture without the menu (main.rs makes the report, `report_made`)
                self.close_menu();
                self.asks.report = Some(String::new());
            }
            Item::RepShow => self.dialog = Some(self.report_lines()),
            Item::RepStick => {
                if !self.stick.mounted {
                    self.toast("No USB stick in the front port");
                } else {
                    let dir = self.report.stick_dir.clone();
                    self.report_save(&dir, false);
                }
            }
            Item::RepKeep => {
                let dir = self.report.keep_dir.clone();
                self.report_save(&dir, true);
            }
            _ => return false,
        }
        true
    }

    /// The preview: each part with its size, what is taken out, where to send it.
    fn report_lines(&self) -> Vec<String> {
        let mut d = vec!["Report a problem".to_string()];
        // two parts a line: with the cadence log and the notes the list stays inside the screen
        if let Some(r) = &self.report.made {
            let parts: Vec<String> =
                r.preview().iter().map(|(t, n)| format!("{}  {}", t, si_short(*n as f64, "B"))).collect();
            d.extend(parts.chunks(2).map(|c| c.join("   ·   ")));
        }
        d.extend([
            "The text holds no serial numbers, addresses or keys".into(),
            "The screenshot shows the screen as it was".into(),
            "GitHub takes no .tar: zip or gzip it, then attach it".into(),
            "to an issue at github.com/dekajoule/oos/issues".into(),
            "Tap to close".into(),
        ]);
        d
    }

    /// Writes the report into `dir` as `oos-report-<UTC hour>.tar` (one more number when taken); on the card the oldest
    /// beyond `KEEP_MAX` and `KEEP_BYTES` go.
    fn report_save(&mut self, dir: &std::path::Path, card: bool) {
        if self.close_refuses("report not saved") {
            return;
        }
        let Some(r) = &self.report.made else { return self.toast("No report: open Report a problem again") };
        let path = next_path(dir, &r.created);
        let stem = path.file_stem().map_or("oos-report".into(), |s| s.to_string_lossy().into_owned());
        let b = r.bundle(&stem);
        match crate::store::write_durable(&path, &b.bytes) {
            Ok(()) => {
                if card {
                    rotate(dir, &path);
                } else {
                    self.flush_stick();
                }
                let place = if card { "on the scope" } else { "on the USB stick" };
                self.toast(&format!("Saved {} {}", crate::store::file_name(&path), place));
            }
            Err(e) => self.toast(&format!("Save failed: {}", e)),
        }
    }
}

/// A report of every section, its lines long and many, with a screenshot of the largest size: for `LAYOUTS`.
#[cfg(test)]
pub(super) fn layout_report() -> crate::report::Report {
    let mut r = crate::report::Report::new(Default::default(), "0.2.3", 0);
    let lines: Vec<String> = (0..2000).map(|i| format!("{:04} {}", i, "w".repeat(60))).collect();
    // the sections of `cmd::report::gather`, with their titles
    let sections = [
        ("software", "Software"),
        ("unit", "Unit"),
        ("system", "System"),
        ("state", "State"),
        ("pipeline", "Pipeline"),
        ("settings", "System settings"),
        ("setup", "Setup"),
        ("log", "Log"),
        ("cadence", "Cadence log"),
        ("crash", "Crash archive"),
    ];
    for (key, title) in sections {
        r.add(key, title, &lines);
    }
    r.png(vec![0; crate::report::PNG_MAX]);
    r
}

/// `oos-report-<YYYYMMDD-HH00>.tar` of the report's hour, `-2` and on after the highest number already there, so a
/// name the card's rotation freed is not given to a newer report.
fn next_path(dir: &std::path::Path, created: &str) -> std::path::PathBuf {
    let d: String = created.chars().filter(|c| c.is_ascii_digit()).collect();
    let stem = format!("oos-report-{}-{}", &d[..8.min(d.len())], &d[8.min(d.len())..]);
    let taken = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().strip_prefix(&stem).and_then(number));
    match taken.max() {
        None => dir.join(format!("{}.tar", stem)),
        Some(n) => dir.join(format!("{}-{}.tar", stem, n + 1)),
    }
}

/// The number of a report in its hour from what follows the hour in its name: `.tar` 1, `-7.tar` 7.
fn number(rest: &str) -> Option<u32> {
    let rest = rest.strip_suffix(".tar")?;
    if rest.is_empty() {
        Some(1)
    } else {
        rest.strip_prefix('-')?.parse().ok()
    }
}

/// `oos-report-YYYYMMDD-HHMM`: the part of a report's name before its number.
const HOUR_NAME: usize = "oos-report-20261211-1400".len();

/// The reports newest first, `new` first of all; within one modification time by the hour and the number in the name
/// (`-10` after `-9`, not before it as text), so the order does not depend on the clock's resolution or on the order
/// of the folder.
fn newest_first(v: &mut [(std::time::SystemTime, std::path::PathBuf, u64)], new: &std::path::Path) {
    let key = |p: &std::path::Path| {
        let n = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let hour = n.get(..HOUR_NAME).unwrap_or("").to_string();
        (hour, n.get(HOUR_NAME..).and_then(number).unwrap_or(0))
    };
    v.sort_by(|a, b| (b.1 == new).cmp(&(a.1 == new)).then(b.0.cmp(&a.0)).then(key(&b.1).cmp(&key(&a.1))));
}

/// The reports in `dir` beyond `KEEP_MAX` and `KEEP_BYTES`, oldest first, removed; never `new`.
fn rotate(dir: &std::path::Path, new: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut v: Vec<(std::time::SystemTime, std::path::PathBuf, u64)> = rd
        .flatten()
        .filter(|e| {
            e.file_name().to_string_lossy().starts_with("oos-report-")
                && e.path().extension().is_some_and(|x| x == "tar")
        })
        .filter_map(|e| {
            let m = e.metadata().ok().filter(|m| m.is_file())?;
            Some((m.modified().ok()?, e.path(), m.len()))
        })
        .collect();
    newest_first(&mut v, new);
    let mut total = 0;
    for (i, (_, p, len)) in v.iter().enumerate() {
        total += len;
        if i > 0 && (i >= KEEP_MAX || total > KEEP_BYTES) {
            let _ = std::fs::remove_file(p);
        }
    }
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
    use super::*;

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

    fn with_dirs() -> (Ui, oos_system::testkit::Scratch) {
        let d = oos_system::testkit::Scratch::new("ui-report");
        let mut u = crate::ui::testkit::demo_ui();
        u.report.keep_dir = d.join("oos/reports");
        u.report.stick_dir = d.join("usb/OOS");
        (u, d)
    }

    fn a_report() -> crate::report::Report {
        let mut r = crate::report::Report::new(Default::default(), "0.2.3", 1_765_461_234);
        r.add("log", "Log", ["a line"]);
        r.png(vec![1, 2, 3]);
        r
    }

    fn toast(u: &Ui) -> String {
        u.toast.as_ref().map(|t| t.0.clone()).unwrap_or_default()
    }

    /// The start menu's entry closes the menu and asks the main loop for the report of the next picture; the report
    /// opens its page with the preview, and closing the page lets the report go.
    #[test]
    fn the_start_menu_makes_a_report_and_the_page_shows_it() {
        let (mut u, _d) = with_dirs();
        u.open_menu(MenuId::Main);
        assert!(u.items(MenuId::Main).contains(&Item::ReportAct));
        u.activate(Item::ReportAct);
        assert!(!u.menu_open && u.asks.report.as_deref() == Some(""));
        u.asks.report = None;
        u.report_made(a_report());
        assert!(u.menu_open && u.menu == MenuId::Report && u.parent == Some(MenuId::Main));
        let d = u.dialog.clone().expect("the preview opens with the page");
        assert_eq!(d[1], "Log  7 B   ·   Screenshot  3 B");
        assert!(d.contains(&"The text holds no serial numbers, addresses or keys".to_string()));
        assert_eq!(u.value(Item::RepContents), "2 parts, 10 B");
        u.step(0.033);
        assert!(u.report.made.is_some(), "kept while the page is open");
        u.close_menu();
        u.step(0.033);
        assert!(u.report.made.is_none(), "gone with the page");
        assert_eq!(u.value(Item::RepContents), "none");
    }

    #[test]
    fn the_stick_needs_a_stick() {
        let (mut u, d) = with_dirs();
        u.report_made(a_report());
        u.activate(Item::RepStick);
        assert_eq!(toast(&u), "No USB stick in the front port");
        u.stick.mounted = true;
        u.activate(Item::RepStick);
        assert_eq!(toast(&u), "Saved oos-report-20251211-1300.tar on the USB stick");
        let t = std::fs::read(d.join("usb/OOS/oos-report-20251211-1300.tar")).unwrap();
        assert_eq!(&t[..36], b"oos-report-20251211-1300/report.json");
        u.activate(Item::RepStick);
        assert_eq!(
            toast(&u),
            "Saved oos-report-20251211-1300-2.tar on the USB stick",
            "one more number, nothing overwritten"
        );
    }

    /// The card keeps the last `KEEP_MAX` reports and never removes the one just saved; nothing is saved once the
    /// card closes.
    #[test]
    fn the_card_keeps_the_last_five() {
        let (mut u, d) = with_dirs();
        let dir = d.join("oos/reports");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.txt"), "not a report").unwrap();
        u.report_made(a_report());
        for _ in 0..7 {
            u.activate(Item::RepKeep);
        }
        assert_eq!(toast(&u), "Saved oos-report-20251211-1300-7.tar on the scope");
        let mut names: Vec<String> =
            std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names.len(), KEEP_MAX + 1, "{:?}", names);
        assert!(
            names.contains(&"notes.txt".to_string()) && names.contains(&"oos-report-20251211-1300-7.tar".to_string())
        );
        u.close_begin(crate::ui::PowerAction::Off);
        u.activate(Item::RepKeep);
        assert_eq!(toast(&u), "Shutting down: report not saved");
    }

    #[test]
    fn rotation_keeps_the_new_one_over_the_byte_limit() {
        let d = oos_system::testkit::Scratch::new("ui-report-rot");
        std::fs::create_dir_all(&*d).unwrap();
        let name = |n: &str| d.join(format!("oos-report-20251211-1300{}.tar", n));
        // the new one alone is over the limit: it stays, the others go
        std::fs::write(name(""), vec![0u8; (KEEP_BYTES + 1) as usize]).unwrap();
        for n in ["-2", "-3"] {
            std::fs::write(name(n), b"x").unwrap();
        }
        rotate(&d, &name(""));
        assert!(name("").exists() && !name("-2").exists() && !name("-3").exists());
        // the same modification time for all: the higher number is the newer one (`-10` after `-9`)
        std::fs::remove_file(name("")).unwrap();
        let t = std::fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH);
        for k in 1..=10 {
            let f = std::fs::File::create(name(&format!("-{}", k))).unwrap();
            f.set_times(t).unwrap();
        }
        rotate(&d, &name("-10"));
        let left: Vec<u32> = (1..=10).filter(|k| name(&format!("-{}", k)).exists()).collect();
        assert_eq!(left, [6, 7, 8, 9, 10]);
    }

    /// The preview of a report of every section, the cadence log and a note among them, fits the screen.
    #[test]
    fn the_largest_preview_fits_the_screen() {
        for ts in crate::model::TEXT_SIZES {
            let mut u = crate::ui::testkit::demo_ui();
            u.m.text_size = ts;
            let mut r = layout_report();
            r.note("screenshot omitted: the page shows device identity");
            u.report_made(r);
            let d = u.dialog.clone().unwrap();
            // as the dialog draws them (`menu_dialog.rs`): 30 px a line below 40, the text in `f.m`, 20 px of margin
            assert!(40 + d.len() as i32 * 30 <= u.scr.h - 20, "{:?}: {} lines", ts, d.len());
            let f = u.fonts();
            assert!(d.iter().all(|l| f.m.width(l) + 40 <= u.scr.w - 20), "{:?}: {:?}", ts, d);
        }
    }

    /// The order of the rotation with one modification time for all, from a shuffled list: the new one, then by the
    /// hour and the number in the name, highest first.
    #[test]
    fn the_rotation_orders_by_the_number_within_one_time() {
        let t = std::time::SystemTime::UNIX_EPOCH;
        let p = |s: &str| std::path::PathBuf::from(format!("/r/oos-report-{}.tar", s));
        let names = ["20251211-1300-3", "20251211-1400", "20251211-1300-10", "20251211-1300", "20251211-1300-9"];
        let mut v: Vec<_> = names.iter().map(|n| (t, p(n), 1)).collect();
        newest_first(&mut v, &p("20251211-1300-3"));
        let got: Vec<String> = v.iter().map(|x| x.1.file_stem().unwrap().to_string_lossy()[11..].to_string()).collect();
        assert_eq!(got, ["20251211-1300-3", "20251211-1400", "20251211-1300-10", "20251211-1300-9", "20251211-1300"]);
    }
}

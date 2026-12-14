// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;

#[test]
fn monitor_view_does_not_reset_panel_peak_rows() {
    for pane in [false, true] {
        let mut u = crate::ui::testkit::demo_ui();
        u.m.hdmi = HdmiMode::Layout;
        u.views_set(2);
        u.view_go(1);
        u.m.view = AView::Scope;
        u.m.pane = 0;
        u.view_go(0);
        u.m.view = if pane { AView::Scope } else { AView::Spectrum };
        u.m.pane = if pane { tables::PANE_SPECTRUM } else { 0 };
        u.relayout();
        u.step(0.04);
        let sp = u.azr.spec.clone().expect("panel spectrum");
        let found = [spectrum::Marker { f: 2.0 * sp.df, dbv: -10.0 }];
        u.azr.peak_rows.clear();
        u.azr.peak_rows.update(u.m.spec_src, pane, &sp, &found, u.now);
        let before: Vec<_> = u.azr.peak_rows.rows().collect();
        assert_eq!(before.len(), 1);

        u.m.hdmi_view = 2;
        for _ in 0..2 {
            u.monitor_analyzer_update();
            assert_eq!(u.azr.peak_rows.rows().collect::<Vec<_>>(), before, "pane {pane}");
        }

        u.m.view = AView::Scope;
        u.m.pane = 0;
        u.analyzer_update();
        assert_eq!(u.azr.peak_rows.rows().count(), 0, "leaving the panel spectrum still clears rows");
    }
}

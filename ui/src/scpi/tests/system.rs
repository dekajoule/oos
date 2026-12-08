// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

use super::*;

// Keep the four fields and the released version format stable for SCPI clients.
#[test]
fn idn_reports_the_current_four_fields() {
    let (mut s, mut ui, cv) = session();
    let reply = line(&mut s, &mut ui, &cv, "*IDN?");
    let fields: Vec<_> = reply.trim_end().split(',').collect();
    let platform = oos_hal::model::platform();
    assert_eq!(
        fields,
        [
            "OOS",
            platform.caps.name.as_str(),
            platform.serial.as_deref().unwrap_or("0"),
            concat!("oos-ui ", env!("CARGO_PKG_VERSION"))
        ]
    );
}

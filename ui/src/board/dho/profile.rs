// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! The DHO800/DHO900's profile for the draw pipeline (ADR 0088 decision 9): the RK3399's documented cores and caches.
//! Four Cortex-A53 with 32 KiB first-level data cache each and 512 KiB second-level cache shared, two Cortex-A72 with
//! 32 KiB and 1 MiB; 64-byte lines and 128-bit NEON on both (Arm Cortex-A53 and Cortex-A72 technical reference
//! manuals, Rockchip RK3399 datasheet). How each value is known: the two kinds of core and their counts are verified
//! on the unit (DHO924S, 2026-12-01: the kernel reports capacities 381 and 1024); the cache sizes, the line size and
//! the vector width are from the documents only, not yet verified on hardware (the unit's kernel does not report
//! them). The source's service terms are not measured yet.

use crate::board::profile::{Cluster, Profile, Service};

pub const PROFILE: Profile = Profile {
    line: 64,
    vector: 16,
    clusters: &[
        Cluster { cores: 4, big: false, l1d: 32 << 10, l2: 512 << 10 },
        Cluster { cores: 2, big: true, l1d: 32 << 10, l2: 1 << 20 },
    ],
    service: Service::UNKNOWN,
};

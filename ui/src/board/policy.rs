// Copyright (C) 2026 dekajoule
// SPDX-License-Identifier: GPL-2.0-or-later

//! What the acquisition thread decides by, of the live compression (docs/fork/compress.md) and of the raw reads of
//! deep records for the measurements (docs/fork/deep-meas.md): the switches, the limits, the factor and the rate
//! limits. They belong to the board layer because the thread reads them (ADR 0074; the board may name only base and
//! the model, ADR 0049); the signal modules `compress` and `deepmeas`, which draw and measure what the thread
//! delivers, name them here (`policy::compress::k_for`, `policy::deep::Want`). Also what the thread last knew of a STOP
//! and of a completed SINGLE (`capture`), for `:SYSTem:STATe?`.

pub mod capture;
pub mod compress;
pub mod deep;

/// A switch of system.conf the acquisition thread decides by: read once (the files do not change while the scope
/// runs), and for tests set for the calling thread (`force`). Always a `static` (the override is found by its place).
pub struct Switch {
    read: Read,
    on: std::sync::OnceLock<bool>,
}

/// How a `Switch` is read: a function, or on unless a flag of system.conf (its way back) is set.
enum Read {
    Fn(fn() -> bool),
    Unless(&'static crate::sysconf::Flag),
}

#[cfg(test)]
thread_local! {
    /// tests: the switches set for this thread (`Switch::force`), by their place
    static FORCED: std::cell::RefCell<Vec<(usize, bool)>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl Switch {
    pub const fn new(read: fn() -> bool) -> Self {
        Switch { read: Read::Fn(read), on: std::sync::OnceLock::new() }
    }

    /// A switch on by default: off where `off`, its way back, is set (in system.conf or its environment variable).
    pub const fn unless(off: &'static crate::sysconf::Flag) -> Self {
        Switch { read: Read::Unless(off), on: std::sync::OnceLock::new() }
    }

    /// What the switch reads with the environment variable's value `env` and the text of the files `conf` (tests):
    /// the same rule as `get` without the test's setting; None for a switch read by a function.
    #[cfg(test)]
    pub fn of(&self, env: Option<&str>, conf: &str) -> Option<bool> {
        match self.read {
            Read::Fn(_) => None,
            Read::Unless(_) => Some(self.read_by(|f| f.of(env, conf))),
        }
    }

    /// The switch's rule, its flag read by `set` (`get`: the environment and the files; `of`: given ones): one place
    /// for both, so the tests of `of` hold what `get` reads.
    fn read_by(&self, set: impl FnOnce(&crate::sysconf::Flag) -> bool) -> bool {
        match self.read {
            Read::Fn(read) => read(),
            Read::Unless(off) => !set(off),
        }
    }

    /// The switch: the test's setting for this thread, else `read` (once).
    pub fn get(&self) -> bool {
        #[cfg(test)]
        if let Some(on) = FORCED.with(|f| f.borrow().iter().find(|x| x.0 == self.id()).map(|x| x.1)) {
            return on;
        }
        *self.on.get_or_init(|| self.read_by(crate::sysconf::Flag::get))
    }

    /// Sets the switch for the calling thread, `None` back to `read` (tests).
    #[cfg(test)]
    pub fn force(&self, on: Option<bool>) {
        FORCED.with(|f| {
            let mut f = f.borrow_mut();
            f.retain(|x| x.0 != self.id());
            f.extend(on.map(|on| (self.id(), on)));
        });
    }

    #[cfg(test)]
    fn id(&self) -> usize {
        self as *const Switch as usize
    }
}

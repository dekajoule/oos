// SPDX-License-Identifier: GPL-2.0-or-later
//! Sequencer failures retain the C2H error kind through every read route.

use std::{fmt, io::ErrorKind};

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Dma { kind: ErrorKind, detail: String },
    Other(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dma { detail, .. } | Self::Other(detail) => f.write_str(detail),
        }
    }
}
impl std::error::Error for Error {}
impl From<String> for Error {
    fn from(s: String) -> Self {
        Self::Other(s)
    }
}
impl From<&str> for Error {
    fn from(s: &str) -> Self {
        Self::Other(s.into())
    }
}
impl From<Error> for String {
    fn from(e: Error) -> Self {
        e.to_string()
    }
}

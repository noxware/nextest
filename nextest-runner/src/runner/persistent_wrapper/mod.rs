// Copyright (c) The nextest Contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Persistent run wrappers communicate over their standard streams.

mod client;
mod output;
mod pool;
mod protocol;

pub(super) use pool::Wrappers;
pub(super) use protocol::{OutputMode, RequestKind, ResponseKind};

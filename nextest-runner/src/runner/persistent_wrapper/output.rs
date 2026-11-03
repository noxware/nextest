// Copyright (c) The nextest Contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

use super::protocol::{OutputMode, OutputStream, invalid};
use crate::test_output::{CaptureStrategy, ChildOutput, ChildSplitOutput};
use std::io::{self, Write};

pub(super) struct Output {
    mode: OutputMode,
    forward: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Output {
    pub fn new(capture: CaptureStrategy) -> Self {
        Self {
            mode: OutputMode::new(capture),
            forward: matches!(capture, CaptureStrategy::None),
            stdout: Vec::new(),
            stderr: Vec::new(),
        }
    }

    pub fn append(&mut self, stream: OutputStream, data: &[u8]) -> io::Result<()> {
        let buffer = match (self.mode, stream) {
            (OutputMode::Split, OutputStream::Stdout)
            | (OutputMode::Combined, OutputStream::Combined) => &mut self.stdout,
            (OutputMode::Split, OutputStream::Stderr) => &mut self.stderr,
            _ => return Err(invalid("output stream does not match capture mode")),
        };
        if self.forward {
            match stream {
                OutputStream::Stderr => {
                    let mut out = io::stderr().lock();
                    out.write_all(data)?;
                    out.flush()?;
                }
                _ => {
                    let mut out = io::stdout().lock();
                    out.write_all(data)?;
                    out.flush()?;
                }
            }
        }
        buffer.extend_from_slice(data);
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.stdout.is_empty() && self.stderr.is_empty()
    }

    pub fn finish(self) -> ChildOutput {
        match self.mode {
            OutputMode::Split => ChildOutput::Split(ChildSplitOutput {
                stdout: Some(bytes::Bytes::from(self.stdout).into()),
                stderr: Some(bytes::Bytes::from(self.stderr).into()),
            }),
            OutputMode::Combined => ChildOutput::Combined {
                output: bytes::Bytes::from(self.stdout).into(),
            },
        }
    }
}

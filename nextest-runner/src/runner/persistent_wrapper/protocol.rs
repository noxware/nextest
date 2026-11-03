// Copyright (c) The nextest Contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Framed JSON messages for the experimental persistent wrapper interface.

use crate::reporter::events::RunWrapperReport;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub(in crate::runner) const VERSION: u32 = 1;
const MAX_FRAME_SIZE: usize = 4 * 1024 * 1024;

#[derive(Debug, Serialize)]
pub(in crate::runner) struct Request {
    pub id: u64,
    pub request: RequestKind,
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(in crate::runner) enum RequestKind {
    Hello {
        version: u32,
        workspace_root: String,
    },
    Lookup {
        binary: String,
        binary_id: String,
        test_name: String,
        args: Vec<String>,
        cwd: String,
        force: bool,
        capture: OutputMode,
    },
    Output {
        attempt: u64,
        stream: OutputStream,
        data: Vec<u8>,
    },
    Complete {
        attempt: u64,
        passed: bool,
    },
    Abandon {
        attempt: u64,
    },
}

#[derive(Debug, Deserialize)]
pub(in crate::runner) struct Response {
    pub id: u64,
    pub response: ResponseKind,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(in crate::runner) enum ResponseKind {
    Ready { version: u32 },
    Hit { report: RunWrapperReport },
    Run,
    Output { stream: OutputStream, data: Vec<u8> },
    Accepted,
    Recorded { report: Option<RunWrapperReport> },
    Error { message: String },
}

pub(in crate::runner) async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    message: &impl Serialize,
) -> io::Result<()> {
    let mut bytes = vec![0; 4];
    serde_json::to_writer(&mut bytes, message).map_err(invalid)?;
    let len = bytes.len() - 4;
    if len > MAX_FRAME_SIZE {
        return Err(invalid("persistent wrapper frame exceeds 4 MiB"));
    }
    bytes[..4].copy_from_slice(&(len as u32).to_be_bytes());
    writer.write_all(&bytes).await
}

pub(in crate::runner) async fn read_frame<T: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
) -> io::Result<T> {
    let len = reader.read_u32().await? as usize;
    if len > MAX_FRAME_SIZE {
        return Err(invalid("persistent wrapper frame exceeds 4 MiB"));
    }
    let mut bytes = vec![0; len];
    reader.read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes).map_err(invalid)
}

pub(in crate::runner) fn invalid(
    message: impl Into<Box<dyn std::error::Error + Send + Sync>>,
) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::runner) enum OutputMode {
    Split,
    Combined,
}
impl OutputMode {
    pub fn new(capture: crate::test_output::CaptureStrategy) -> Self {
        match capture {
            crate::test_output::CaptureStrategy::Combined => Self::Combined,
            _ => Self::Split,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::runner) enum OutputStream {
    Stdout,
    Stderr,
    Combined,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn rejects_bad_frames_and_invalid_reports() {
        for bytes in [
            vec![0, 0],
            vec![0, 0, 0, 3, b'{'],
            vec![0, 0, 0, 1, b'x'],
            ((MAX_FRAME_SIZE + 1) as u32).to_be_bytes().to_vec(),
        ] {
            assert!(read_frame::<Response>(&mut bytes.as_slice()).await.is_err());
        }
        let mut bytes = Vec::new();
        write_frame(
            &mut bytes,
            &json!({"id":1,"response":{"type":"hit","report":{"label":"invalid\nlabel"}}}),
        )
        .await
        .unwrap();
        assert!(read_frame::<Response>(&mut bytes.as_slice()).await.is_err());
    }
}

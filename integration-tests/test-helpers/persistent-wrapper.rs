// Copyright (c) The nextest Contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! A protocol peer for persistent wrapper integration tests.

use serde_json::{Value, json};
use std::{
    env,
    fs::OpenOptions,
    io::{self, Read, Write},
    process,
};

fn main() {
    let mode = env::var("PERSISTENT_MODE").unwrap();
    let mut audit = OpenOptions::new()
        .create(true)
        .append(true)
        .open(env::var_os("PERSISTENT_AUDIT").unwrap())
        .unwrap();
    writeln!(audit, "start {}", process::id()).unwrap();
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut delayed = None;
    loop {
        let mut header = [0; 4];
        if input.read_exact(&mut header).is_err() {
            break;
        }
        let mut bytes = vec![0; u32::from_be_bytes(header) as usize];
        input.read_exact(&mut bytes).unwrap();
        let message: Value = serde_json::from_slice(&bytes).unwrap();
        let request = &message["request"];
        let id = message["id"].as_u64().unwrap();
        writeln!(audit, "{request}").unwrap();
        let response = match request["type"].as_str().unwrap() {
            "hello" => json!({"type": "ready", "version": 1}),
            "lookup" if mode == "exit" => process::exit(0),
            "lookup" if mode == "hang" => {
                #[cfg(unix)]
                nix::sys::signal::kill(nix::unistd::getppid(), nix::sys::signal::Signal::SIGINT)
                    .unwrap();
                let _ = input.read_to_end(&mut Vec::new());
                break;
            }
            "lookup" if mode == "reverse" => {
                if let Some((old_id, old_name)) = delayed.take() {
                    send(
                        &mut output,
                        id,
                        json!({"type":"hit","report":{"label":request["test_name"],"category":"cached"}}),
                    );
                    send(
                        &mut output,
                        old_id,
                        json!({"type":"hit","report":{"label":old_name,"category":"cached"}}),
                    );
                } else {
                    delayed = Some((id, request["test_name"].clone()));
                }
                continue;
            }
            "lookup" if mode == "invalid" => {
                output.write_all(&5u32.to_be_bytes()).unwrap();
                output.write_all(b"xxxxx").unwrap();
                output.flush().unwrap();
                continue;
            }
            "lookup" if mode == "hit" => {
                for (stream, bytes) in [
                    ("stdout", b"cached stdout\n".as_slice()),
                    ("stderr", b"cached stderr\n".as_slice()),
                ] {
                    send(
                        &mut output,
                        id,
                        json!({"type": "output", "stream": stream, "data": bytes}),
                    );
                }
                json!({"type": "hit", "report": {"label": "cached", "category": "cached"}})
            }
            "lookup" => json!({"type": "run"}),
            "output" => json!({"type": "accepted"}),
            "complete" => {
                json!({"type": "recorded", "report": {"label": "executed", "category": "executed"}})
            }
            "abandon" => continue,
            other => panic!("unexpected request {other}"),
        };
        send(&mut output, id, response);
    }
    writeln!(audit, "eof").unwrap();
}

fn send(output: &mut impl Write, id: u64, response: Value) {
    let bytes = serde_json::to_vec(&json!({"id": id, "response": response})).unwrap();
    output
        .write_all(&(bytes.len() as u32).to_be_bytes())
        .unwrap();
    output.write_all(&bytes).unwrap();
    output.flush().unwrap();
}

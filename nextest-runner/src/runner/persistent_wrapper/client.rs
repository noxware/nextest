// Copyright (c) The nextest Contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! Multiplexed requests to one child process, owned for the duration of a run.

use super::{
    output::Output,
    protocol::{self, OutputStream, Request, RequestKind, Response, ResponseKind, invalid},
};
use crate::test_output::{CaptureStrategy, ChildOutput};
use std::{
    collections::HashMap,
    io,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::BufReader,
    process::Child,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

pub(in crate::runner) type Result<T> = std::result::Result<T, Arc<io::Error>>;
type Reply = mpsc::UnboundedSender<Result<ResponseKind>>;

enum Message {
    Call(Request, Option<Reply>),
    Shutdown(oneshot::Sender<()>),
}

#[derive(Debug)]
pub(in crate::runner) struct Client {
    tx: mpsc::UnboundedSender<Message>,
    next_id: AtomicU64,
    task: JoinHandle<()>,
}

impl Client {
    pub async fn start(command: Command, workspace: String) -> Result<Arc<Self>> {
        let child = crate::test_command::spawn_persistent(command).map_err(Arc::new)?;
        let (tx, rx) = mpsc::unbounded_channel();
        let client = Arc::new(Self {
            tx,
            next_id: AtomicU64::new(1),
            task: tokio::spawn(serve(child, rx)),
        });
        match client
            .call(RequestKind::Hello {
                version: protocol::VERSION,
                workspace_root: workspace,
            })
            .await?
        {
            ResponseKind::Ready {
                version: protocol::VERSION,
            } => Ok(client),
            _ => Err(Arc::new(invalid(
                "expected a compatible persistent wrapper greeting",
            ))),
        }
    }

    pub fn attempt(self: &Arc<Self>) -> Attempt {
        Attempt {
            client: self.clone(),
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            pending: AtomicBool::new(true),
        }
    }

    async fn exchange(
        &self,
        id: u64,
        request: RequestKind,
        mut output: Option<&mut Output>,
    ) -> Result<ResponseKind> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        self.tx
            .send(Message::Call(Request { id, request }, Some(tx)))
            .map_err(|_| Arc::new(io::Error::other("persistent wrapper disconnected")))?;
        while let Some(response) = rx.recv().await {
            match response? {
                ResponseKind::Output { stream, data } => {
                    output
                        .as_mut()
                        .ok_or_else(|| Arc::new(invalid("unexpected output frame")))?
                        .append(stream, &data)
                        .map_err(Arc::new)?;
                }
                ResponseKind::Error { message } => return Err(Arc::new(io::Error::other(message))),
                response => return Ok(response),
            }
        }
        Err(Arc::new(io::Error::other(
            "persistent wrapper disconnected",
        )))
    }

    async fn call(&self, request: RequestKind) -> Result<ResponseKind> {
        self.exchange(self.next_id.fetch_add(1, Ordering::Relaxed), request, None)
            .await
    }

    pub async fn shutdown(&self) {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(Message::Shutdown(tx)).is_ok() {
            let _ = rx.await;
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(in crate::runner) struct Attempt {
    client: Arc<Client>,
    id: u64,
    pending: AtomicBool,
}

impl Attempt {
    pub async fn lookup(
        &self,
        request: RequestKind,
        capture: CaptureStrategy,
    ) -> Result<(ResponseKind, ChildOutput)> {
        let mut output = Output::new(capture);
        let response = self
            .client
            .exchange(self.id, request, Some(&mut output))
            .await?;
        if !matches!(response, ResponseKind::Hit { .. }) && !output.is_empty() {
            return Err(Arc::new(invalid("output was returned without a cache hit")));
        }
        if matches!(response, ResponseKind::Hit { .. }) {
            self.pending.store(false, Ordering::Relaxed);
        }
        Ok((response, output.finish()))
    }

    pub async fn complete(&self, passed: bool, output: &ChildOutput) -> Result<ResponseKind> {
        if passed {
            match output {
                ChildOutput::Split(output) => {
                    if let Some(stdout) = &output.stdout {
                        self.upload(OutputStream::Stdout, stdout.buf()).await?;
                    }
                    if let Some(stderr) = &output.stderr {
                        self.upload(OutputStream::Stderr, stderr.buf()).await?;
                    }
                }
                ChildOutput::Combined { output } => {
                    self.upload(OutputStream::Combined, output.buf()).await?
                }
            }
        }
        let response = self
            .client
            .call(RequestKind::Complete {
                attempt: self.id,
                passed,
            })
            .await?;
        self.pending.store(false, Ordering::Relaxed);
        Ok(response)
    }

    async fn upload(&self, stream: OutputStream, data: &[u8]) -> Result<()> {
        for chunk in data.chunks(32 * 1024) {
            let response = self
                .client
                .call(RequestKind::Output {
                    attempt: self.id,
                    stream,
                    data: chunk.to_vec(),
                })
                .await?;
            if !matches!(response, ResponseKind::Accepted) {
                return Err(Arc::new(invalid("expected output acknowledgement")));
            }
        }
        Ok(())
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        if !self.pending.load(Ordering::Relaxed) {
            return;
        }
        // Also releases misses whose test failed to spawn or whose lookup was cancelled.
        let _ = self.client.tx.send(Message::Call(
            Request {
                id: self.client.next_id.fetch_add(1, Ordering::Relaxed),
                request: RequestKind::Abandon { attempt: self.id },
            },
            None,
        ));
    }
}

struct IoTask(JoinHandle<()>);
impl Drop for IoTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn serve(mut child: Child, mut rx: mpsc::UnboundedReceiver<Message>) {
    let mut stdin = child.stdin.take().expect("piped stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
    let (outgoing, mut writes) = mpsc::unbounded_channel::<Request>();
    let (incoming, mut responses) = mpsc::channel::<io::Result<Response>>(16);
    let errors = incoming.clone();
    // Read and write independently so large outputs cannot deadlock full pipes.
    let mut writer = IoTask(tokio::spawn(async move {
        while let Some(request) = writes.recv().await {
            if let Err(error) = protocol::write_frame(&mut stdin, &request).await {
                let _ = errors.send(Err(error)).await;
                return;
            }
        }
    }));
    let _reader = IoTask(tokio::spawn(async move {
        loop {
            let response = protocol::read_frame(&mut stdout).await;
            let failed = response.is_err();
            if incoming.send(response).await.is_err() || failed {
                return;
            }
        }
    }));
    let mut pending: HashMap<u64, Reply> = HashMap::new();
    let mut shutdown = None;
    let result: io::Result<()> = async {
        loop {
            tokio::select! {
                response = responses.recv() => {
                    let response = response.ok_or_else(|| io::Error::other("persistent wrapper disconnected"))??;
                    let reply = if matches!(response.response, ResponseKind::Output { .. }) {
                        pending.get(&response.id).cloned()
                    } else {
                        pending.remove(&response.id)
                    }.ok_or_else(|| invalid("unexpected persistent wrapper response ID"))?;
                    let _ = reply.send(Ok(response.response));
                }
                message = rx.recv() => match message {
                    Some(Message::Call(request, reply)) => {
                        if let Some(reply) = reply { pending.insert(request.id, reply); }
                        outgoing.send(request).map_err(|_| io::Error::other("persistent wrapper stopped reading"))?;
                    }
                    Some(Message::Shutdown(ack)) => { shutdown = Some(ack); return Ok(()); }
                    None => return Ok(()),
                }
            }
        }
    }.await;
    let error = Arc::new(
        result
            .err()
            .unwrap_or_else(|| io::Error::other("persistent wrapper stopped")),
    );
    for (_, reply) in pending {
        let _ = reply.send(Err(error.clone()));
    }
    // Drain requests and close stdin, then reap even a peer that ignores EOF.
    drop(outgoing);
    if tokio::time::timeout(Duration::from_secs(1), &mut writer.0)
        .await
        .is_err()
    {
        writer.0.abort();
    }
    if tokio::time::timeout(Duration::from_secs(1), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
    if let Some(ack) = shutdown {
        let _ = ack.send(());
    }
}

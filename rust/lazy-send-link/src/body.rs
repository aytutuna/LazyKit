//! A request's body as the router reads it: after the head, with the bytes that came with it,
//! idle limits between reads and `100 Continue` sent when the first byte is asked for.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

use crate::http::CONTINUE_RESPONSE;
use std::io;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

pub struct Body<'a> {
    stream: &'a mut dyn Stream,
    prefix: Vec<u8>,
    prefix_used: usize,
    remaining: u64,
    send_continue: bool,
    started: bool,
    idle: Duration,
    // A small body (pairing) has this long in all, from its first read.
    total: Option<(Duration, Option<Instant>)>,
}

impl<'a> Body<'a> {
    pub fn new(
        stream: &'a mut dyn Stream,
        length: u64,
        prefix: &[u8],
        expects_continue: bool,
        idle: Duration,
        small_total: Option<Duration>,
    ) -> Self {
        let keep = prefix
            .len()
            .min(usize::try_from(length).unwrap_or(usize::MAX));
        Self {
            stream,
            prefix: prefix[..keep].to_vec(),
            prefix_used: 0,
            remaining: length,
            send_continue: expects_continue,
            started: false,
            idle,
            total: small_total.map(|t| (t, None)),
        }
    }

    /// The connection itself, for the answer.
    pub fn stream(&mut self) -> &mut dyn Stream {
        &mut *self.stream
    }

    /// Resolves when the other side has closed the connection (or it broke), reading and dropping
    /// whatever else it sends. For waiting on a person while the guest may give up.
    pub async fn closed(&mut self) {
        let mut buf = [0u8; 512];
        while matches!(self.stream.read(&mut buf).await, Ok(n) if n > 0) {}
    }

    /// The bytes not read yet.
    pub fn remaining(&self) -> u64 {
        self.remaining
    }

    /// The client asked to wait and has not been told to send: its body will never come.
    pub fn is_withheld(&self) -> bool {
        self.send_continue && !self.started && self.remaining > 0
    }

    /// Up to `buf.len()` bytes of the body; 0 at its end or when the connection ended early.
    pub async fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        if !self.started {
            self.started = true;
            if self.send_continue {
                self.write_idle(CONTINUE_RESPONSE).await?;
            }
        }
        let count = if self.prefix_used < self.prefix.len() {
            let n = buf.len().min(self.prefix.len() - self.prefix_used);
            buf[..n].copy_from_slice(&self.prefix[self.prefix_used..self.prefix_used + n]);
            self.prefix_used += n;
            n
        } else {
            let limit = buf
                .len()
                .min(usize::try_from(self.remaining).unwrap_or(usize::MAX));
            let wait = self.wait_left();
            match tokio::time::timeout(wait, self.stream.read(&mut buf[..limit])).await {
                Ok(read) => read?,
                Err(_) => return Err(io::ErrorKind::TimedOut.into()),
            }
        };
        self.remaining -= count as u64;
        Ok(count)
    }

    pub async fn read_exact_all(&mut self, length: u64) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0u8; length as usize];
        let mut filled = 0;
        while filled < bytes.len() {
            let n = self.read(&mut bytes[filled..]).await?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            filled += n;
        }
        Ok(bytes)
    }

    /// Reads and drops what is left when it is at most `max` bytes, so the connection can close
    /// without cutting the client off mid-send; a withheld body needs no reading.
    pub async fn discard(&mut self, max: u64) -> bool {
        if self.is_withheld() || self.remaining == 0 {
            return true;
        }
        if self.remaining > max {
            return false;
        }
        let mut buf = vec![0u8; 64 * 1024];
        while self.remaining > 0 {
            match self.read(&mut buf).await {
                Ok(n) if n > 0 => {}
                _ => return false,
            }
        }
        true
    }

    fn wait_left(&mut self) -> Duration {
        match &mut self.total {
            None => self.idle,
            Some((total, started)) => {
                let begun = *started.get_or_insert_with(Instant::now);
                total.saturating_sub(begun.elapsed()).min(self.idle)
            }
        }
    }

    async fn write_idle(&mut self, data: &[u8]) -> io::Result<()> {
        match tokio::time::timeout(self.idle, self.stream.write_all(data)).await {
            Ok(done) => done,
            Err(_) => Err(io::ErrorKind::TimedOut.into()),
        }
    }
}

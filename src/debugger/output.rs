//! Bounded capture of the debugged program's output.
//!
//! A reader appends and never waits for a display: it only copies into the buffer. Displays
//! take copies of ranges at their own speed.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::types::{ExecutionGeneration, Stream};

/// Generations whose output stays available: the current one and the one before it.
const RETAINED_GENERATIONS: usize = 2;

/// What is known about one stream of one generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamState {
    /// No writer connected yet. Not an end of output.
    Waiting,
    Connected,
    /// Every writer closed the stream after a connection.
    Ended,
    /// The reader was stopped before the writers closed the stream.
    Cancelled,
}

impl StreamState {
    pub(crate) fn is_final(self) -> bool {
        matches!(self, Self::Ended | Self::Cancelled)
    }
}

/// How far a stream has come: what changes when output arrives or the stream ends. Telling a
/// front end that it changed is enough for it to read the stream again.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Progress {
    retained: usize,
    dropped: u64,
    state: Option<StreamState>,
}

/// A copy of a range of the retained output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OutputChunk {
    pub(crate) bytes: Vec<u8>,
    /// The offset to ask for next.
    pub(crate) next: usize,
    pub(crate) state: StreamState,
    /// Bytes received after the limit was reached. They are not retained.
    pub(crate) dropped: u64,
}

/// Keeps the first `limit` bytes of a stream and counts the rest.
#[derive(Debug)]
pub(crate) struct OutputBuffer {
    limit: usize,
    inner: Mutex<Inner>,
}

#[derive(Debug)]
struct Inner {
    bytes: Vec<u8>,
    dropped: u64,
    state: StreamState,
}

impl OutputBuffer {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            inner: Mutex::new(Inner {
                bytes: Vec::new(),
                dropped: 0,
                state: StreamState::Waiting,
            }),
        }
    }

    pub(crate) fn append(&self, data: &[u8]) {
        let mut inner = self.lock();
        if inner.state.is_final() {
            return;
        }
        let retained = self.limit.saturating_sub(inner.bytes.len()).min(data.len());
        inner.bytes.extend_from_slice(&data[..retained]);
        inner.dropped += (data.len() - retained) as u64;
    }

    /// Records progress of the stream. A final state never changes again.
    pub(crate) fn set_state(&self, state: StreamState) {
        let mut inner = self.lock();
        if !inner.state.is_final() {
            inner.state = state;
        }
    }

    pub(crate) fn state(&self) -> StreamState {
        self.lock().state
    }

    /// Without copying anything.
    pub(crate) fn progress(&self) -> Progress {
        let inner = self.lock();
        Progress {
            retained: inner.bytes.len(),
            dropped: inner.dropped,
            state: Some(inner.state),
        }
    }

    /// At most `max` retained bytes from `offset`.
    pub(crate) fn read_from(&self, offset: usize, max: usize) -> OutputChunk {
        let inner = self.lock();
        let start = offset.min(inner.bytes.len());
        let end = start.saturating_add(max).min(inner.bytes.len());
        OutputChunk {
            bytes: inner.bytes[start..end].to_vec(),
            next: end,
            state: inner.state,
            dropped: inner.dropped,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The output of one execution generation. Another generation has its own buffers, so late
/// output of an old run can never appear in a new one.
#[derive(Debug)]
pub(crate) struct GenerationOutput {
    stdout: Arc<OutputBuffer>,
    stderr: Arc<OutputBuffer>,
}

impl GenerationOutput {
    pub(crate) fn new() -> Self {
        let buffer = || Arc::new(OutputBuffer::new(crate::runner::MAX_CAPTURE_BYTES));
        Self {
            stdout: buffer(),
            stderr: buffer(),
        }
    }

    pub(crate) fn stream(&self, stream: Stream) -> &Arc<OutputBuffer> {
        match stream {
            Stream::Stdout => &self.stdout,
            Stream::Stderr => &self.stderr,
        }
    }
}

/// The output of the runs of a session, each under its own number.
#[derive(Debug, Default)]
pub(super) struct Outputs(Mutex<BTreeMap<u32, Arc<GenerationOutput>>>);

impl Outputs {
    pub(super) fn add(&self, generation: ExecutionGeneration) -> Arc<GenerationOutput> {
        let output = Arc::new(GenerationOutput::new());
        let mut outputs = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        outputs.insert(generation.0, Arc::clone(&output));
        while outputs.len() > RETAINED_GENERATIONS {
            outputs.pop_first();
        }
        output
    }

    pub(super) fn get(&self, generation: ExecutionGeneration) -> Option<Arc<GenerationOutput>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&generation.0)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_prefix_and_counts_everything_after_the_limit() {
        let buffer = OutputBuffer::new(5);
        buffer.append(b"abc");
        assert_eq!(buffer.read_from(0, 100).dropped, 0);
        buffer.append(b"defg");
        buffer.append(b"hij");
        let chunk = buffer.read_from(0, 100);
        assert_eq!(chunk.bytes, b"abcde");
        assert_eq!(chunk.dropped, 5);
        assert_eq!(chunk.next, 5);
    }

    #[test]
    fn ranges_continue_where_the_last_one_ended() {
        let buffer = OutputBuffer::new(100);
        buffer.append(b"abcdef");
        let first = buffer.read_from(0, 4);
        assert_eq!(first.bytes, b"abcd");
        buffer.append(b"gh");
        let second = buffer.read_from(first.next, 100);
        assert_eq!(second.bytes, b"efgh");
        assert!(buffer.read_from(second.next, 100).bytes.is_empty());
        assert!(buffer.read_from(1000, 100).bytes.is_empty());
    }

    #[test]
    fn progress_changes_with_every_byte_count_and_state() {
        let buffer = OutputBuffer::new(3);
        let mut seen = vec![Progress::default(), buffer.progress()];
        buffer.set_state(StreamState::Connected);
        seen.push(buffer.progress());
        buffer.append(b"ab");
        seen.push(buffer.progress());
        buffer.append(b"cd");
        seen.push(buffer.progress());
        buffer.append(b"e");
        seen.push(buffer.progress());
        buffer.set_state(StreamState::Ended);
        seen.push(buffer.progress());
        for (index, progress) in seen.iter().enumerate() {
            assert!(!seen[..index].contains(progress), "{seen:?}");
        }
        buffer.append(b"late");
        assert_eq!(buffer.progress(), *seen.last().unwrap());
    }

    #[test]
    fn a_finished_stream_accepts_nothing_more() {
        let buffer = OutputBuffer::new(100);
        assert_eq!(buffer.state(), StreamState::Waiting);
        buffer.set_state(StreamState::Connected);
        buffer.append(b"old");
        buffer.set_state(StreamState::Cancelled);
        buffer.append(b"late");
        buffer.set_state(StreamState::Ended);
        let chunk = buffer.read_from(0, 100);
        assert_eq!(chunk.bytes, b"old");
        assert_eq!(chunk.state, StreamState::Cancelled);
        assert_eq!(chunk.dropped, 0);
    }
}

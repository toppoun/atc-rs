//! The files with which a run of the program is asked for and answered, as the owner handles
//! them: `gen/<n>.request.json` in, `gen/<n>.ready.json` out. Nothing in here depends on the
//! operating system.
//!
//! Which request is the next one is not known here. [`Session`] alone counts them, and this
//! asks it every time, so what was read cannot get ahead of what was decided. The record of a
//! host, which says who may ask, is read only when the session can make something of it, too.

use std::io;
use std::time::{Duration, Instant};

use super::bridge::{AdapterStarted, GenerationRequest, Ready, ReadyAnswer, RequestFile, numbered};
use super::session::{Input, Session};
use super::store::SessionDir;
use super::types::{AdapterInstanceId, ExecutionGeneration, RequestNumber, SessionId};

/// How long a request that is there may stay unreadable. Together with `Limits::settle` it is
/// shorter than the adapter's side waits for its answer.
const UNREADABLE_LIMIT: Duration = Duration::from_secs(3);

/// Reads the requests.
#[derive(Debug, Default)]
pub(super) struct Requests {
    /// Since when the next one is there but cannot be read.
    failing_since: Option<Instant>,
}

impl Requests {
    /// The request that `session` waits for, if its file is there.
    ///
    /// Files appear complete, so one whose content is no request will not become one. Every
    /// other error says nothing about the request: the number stays the next one, and the file
    /// is read again. If that lasts, the session cannot go on.
    pub(super) fn read(
        &mut self,
        directory: &SessionDir,
        session: &Session,
        now: Instant,
    ) -> Option<Input> {
        let number = session.next_request()?;
        let name = numbered(number.0, "request");
        let file = match directory.generations.read::<GenerationRequest>(&name) {
            Ok(request) => request.map(RequestFile::Request),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                Some(RequestFile::Malformed(error.to_string()))
            }
            Err(error) => {
                let since = *self.failing_since.get_or_insert(now);
                let lasts = now.duration_since(since) >= UNREADABLE_LIMIT;
                return lasts.then(|| files_unusable(&error));
            }
        };
        self.failing_since = None;
        file.map(|file| Input::RequestRead { number, file })
    }
}

/// What to tell the session when its files cannot be read.
pub(super) fn files_unusable(error: &io::Error) -> Input {
    Input::Failed(format!(
        "the files of the debug session cannot be used: {error}"
    ))
}

/// What the host of `adapter` recorded before it started anything, once it did and `session`
/// can tell whether it is the next one.
pub(super) fn registration(
    directory: &SessionDir,
    session: &Session,
    adapter: AdapterInstanceId,
) -> io::Result<Option<AdapterStarted>> {
    if !session.expects_adapter() {
        return Ok(None);
    }
    let started = directory
        .adapters
        .read::<AdapterStarted>(&numbered(adapter.0, "started"))?;
    Ok(started.filter(|started| started.adapter == adapter))
}

/// Answers the request in file `number`. Whoever wrote it looks for the answer under that
/// number, whatever the request itself says.
pub(super) fn answer(
    directory: &SessionDir,
    session: &SessionId,
    number: RequestNumber,
    request: &GenerationRequest,
    answer: ReadyAnswer,
) -> io::Result<()> {
    directory.generations.publish(
        &numbered(number.0, "ready"),
        &Ready {
            session: session.clone(),
            adapter: request.adapter,
            generation: ExecutionGeneration(number.0),
            nonce: request.nonce.clone(),
            answer,
        },
    )
}

#[cfg(test)]
#[path = "requests_tests.rs"]
mod tests;

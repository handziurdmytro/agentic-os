use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use aos_core::{BoxFuture, Event, RoutingObservation, SessionId};

use crate::{EventIndex, EventLog, Result, SessionInfo, check_batch, observation_of};

#[derive(Debug, Default)]
pub struct MemoryEventLog {
    sessions: Mutex<HashMap<SessionId, Vec<Event>>>,
}

impl MemoryEventLog {
    fn lock(&self) -> MutexGuard<'_, HashMap<SessionId, Vec<Event>>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn append_now(&self, events: Vec<Event>) -> Result<()> {
        let Some(session) = events.first().map(|ev| ev.session.clone()) else {
            return Ok(());
        };
        let mut sessions = self.lock();
        let next = sessions
            .get(&session)
            .map_or(0, |log| u64::try_from(log.len()).unwrap_or(u64::MAX));
        check_batch(&events, next)?;
        sessions.entry(session).or_default().extend(events);
        Ok(())
    }

    fn read_now(&self, session: &SessionId, from: u64) -> Vec<Event> {
        self.lock().get(session).map_or_else(Vec::new, |log| {
            log.iter().filter(|ev| ev.seq >= from).cloned().collect()
        })
    }

    fn next_seq_now(&self, session: &SessionId) -> u64 {
        self.lock()
            .get(session)
            .map_or(0, |log| u64::try_from(log.len()).unwrap_or(u64::MAX))
    }
}

impl EventLog for MemoryEventLog {
    fn append(&self, events: Vec<Event>) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move { self.append_now(events) })
    }

    fn read<'a>(&'a self, session: &'a SessionId, from: u64) -> BoxFuture<'a, Result<Vec<Event>>> {
        Box::pin(async move { Ok(self.read_now(session, from)) })
    }

    fn next_seq<'a>(&'a self, session: &'a SessionId) -> BoxFuture<'a, Result<u64>> {
        Box::pin(async move { Ok(self.next_seq_now(session)) })
    }
}

impl MemoryEventLog {
    fn sorted(&self) -> Vec<(SessionId, Vec<Event>)> {
        let mut all: Vec<_> = self
            .lock()
            .iter()
            .map(|(s, log)| (s.clone(), log.clone()))
            .collect();
        all.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        all
    }
}

fn info_of(session: &SessionId, log: &[Event]) -> SessionInfo {
    SessionInfo {
        session: session.clone(),
        last_seq: u64::try_from(log.len().saturating_sub(1)).unwrap_or(u64::MAX),
        started_at_unix_ms: log.first().map_or(0, |ev| ev.at_unix_ms),
    }
}

impl EventIndex for MemoryEventLog {
    fn sessions(&self) -> BoxFuture<'_, Result<Vec<SessionInfo>>> {
        Box::pin(async move {
            Ok(self
                .sorted()
                .iter()
                .map(|(s, log)| info_of(s, log))
                .collect())
        })
    }

    fn request_sessions(&self) -> BoxFuture<'_, Result<Vec<SessionInfo>>> {
        Box::pin(async move {
            let mut out: Vec<SessionInfo> = self
                .sorted()
                .iter()
                .filter(|(_, log)| {
                    log.first().is_some_and(|ev| {
                        matches!(ev.kind, aos_core::EventKind::RequestReceived { .. })
                    })
                })
                .map(|(s, log)| info_of(s, log))
                .collect();
            out.sort_by_key(|a| std::cmp::Reverse(a.started_at_unix_ms));
            Ok(out)
        })
    }

    fn routing_observations(&self) -> BoxFuture<'_, Result<Vec<RoutingObservation>>> {
        Box::pin(async move {
            Ok(self
                .sorted()
                .iter()
                .flat_map(|(_, log)| log.iter())
                .filter_map(|ev| observation_of(&ev.kind))
                .collect())
        })
    }

    fn routing_sessions(&self) -> BoxFuture<'_, Result<Vec<SessionId>>> {
        Box::pin(async move {
            Ok(self
                .sorted()
                .into_iter()
                .filter(|(_, log)| {
                    log.iter()
                        .any(|ev| matches!(ev.kind, aos_core::EventKind::AttemptRecorded { .. }))
                })
                .map(|(s, _)| s)
                .collect())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    use aos_core::{Event, EventKind, RequestId, SessionId};

    use super::MemoryEventLog;
    use crate::{Error, EventLog};

    fn block_on<F: Future>(fut: F) -> F::Output {
        let mut cx = Context::from_waker(Waker::noop());
        let mut fut = std::pin::pin!(fut);
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(value) => value,
            Poll::Pending => unreachable!("in-memory futures complete on the first poll"),
        }
    }

    fn _assert_dyn(_: &dyn EventLog) {}

    fn session(name: &str) -> SessionId {
        SessionId::new(name).unwrap()
    }

    fn event(session_name: &str, seq: u64) -> Event {
        Event {
            session: session(session_name),
            seq,
            at_unix_ms: 1,
            node: None,
            kind: EventKind::RequestReceived {
                request: RequestId::new("req-1").unwrap(),
                text: format!("event {seq}"),
                workdir: String::new(),
            },
        }
    }

    fn unknown(session_name: &str, seq: u64) -> Event {
        Event {
            kind: EventKind::Unknown,
            ..event(session_name, seq)
        }
    }

    #[test]
    fn append_then_read_in_order() {
        let log = MemoryEventLog::default();
        _assert_dyn(&log);
        let s = session("s1");
        block_on(log.append(vec![event("s1", 0), event("s1", 1)])).unwrap();
        block_on(log.append(vec![event("s1", 2)])).unwrap();
        let read = block_on(log.read(&s, 0)).unwrap();
        assert_eq!(read, vec![event("s1", 0), event("s1", 1), event("s1", 2)]);
        assert_eq!(block_on(log.next_seq(&s)).unwrap(), 3);
    }

    #[test]
    fn wrong_first_seq_conflicts() {
        let log = MemoryEventLog::default();
        let err = block_on(log.append(vec![event("s1", 1)])).unwrap_err();
        assert!(matches!(
            err,
            Error::SeqConflict {
                expected: 0,
                got: 1,
                ..
            }
        ));
        block_on(log.append(vec![event("s1", 0)])).unwrap();
        let err = block_on(log.append(vec![event("s1", 0)])).unwrap_err();
        assert!(matches!(
            err,
            Error::SeqConflict {
                expected: 1,
                got: 0,
                ..
            }
        ));
    }

    #[test]
    fn non_contiguous_batch_rejected_atomically() {
        let log = MemoryEventLog::default();
        let s = session("s1");
        let err = block_on(log.append(vec![event("s1", 0), event("s1", 2)])).unwrap_err();
        assert!(matches!(err, Error::InvalidBatch(_)));
        assert!(block_on(log.read(&s, 0)).unwrap().is_empty());
        assert_eq!(block_on(log.next_seq(&s)).unwrap(), 0);
    }

    #[test]
    fn mixed_session_batch_rejected() {
        let log = MemoryEventLog::default();
        let err = block_on(log.append(vec![event("s1", 0), event("s2", 1)])).unwrap_err();
        assert!(matches!(err, Error::InvalidBatch(_)));
        assert_eq!(block_on(log.next_seq(&session("s1"))).unwrap(), 0);
        assert_eq!(block_on(log.next_seq(&session("s2"))).unwrap(), 0);
    }

    #[test]
    fn unknown_kind_rejected() {
        let log = MemoryEventLog::default();
        let err = block_on(log.append(vec![unknown("s1", 0)])).unwrap_err();
        assert!(matches!(err, Error::InvalidBatch(_)));
        assert_eq!(block_on(log.next_seq(&session("s1"))).unwrap(), 0);
    }

    #[test]
    fn next_seq_of_empty_session_is_zero() {
        let log = MemoryEventLog::default();
        let s = session("never-written");
        assert_eq!(block_on(log.next_seq(&s)).unwrap(), 0);
        assert!(block_on(log.read(&s, 0)).unwrap().is_empty());
        block_on(log.append(Vec::new())).unwrap();
        assert_eq!(block_on(log.next_seq(&s)).unwrap(), 0);
    }

    #[test]
    fn read_from_offset() {
        let log = MemoryEventLog::default();
        let s = session("s1");
        block_on(log.append((0..4).map(|seq| event("s1", seq)).collect())).unwrap();
        assert_eq!(
            block_on(log.read(&s, 2)).unwrap(),
            vec![event("s1", 2), event("s1", 3)]
        );
        assert!(block_on(log.read(&s, 4)).unwrap().is_empty());
    }
}

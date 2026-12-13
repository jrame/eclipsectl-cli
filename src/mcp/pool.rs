use super::Session;
use crate::{ipc::Response, operations::Server};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::HashMap,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    sync::{Mutex as SessionMutex, MutexGuard},
    task::JoinSet,
    time::{error::Elapsed, timeout},
};

const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const CAPACITY: NonZeroUsize = NonZeroUsize::new(64).unwrap();
pub(super) const IDLE_TIMEOUT: Duration = Duration::from_secs(120);

pub(super) type SessionKey = [u8; 32];
type Slot = Arc<SessionMutex<Option<Session>>>;

struct Entry {
    server: Server,
    slot: Slot,
    reservations: usize,
    requests: u64,
    last_used: Instant,
}

#[derive(Default)]
struct State {
    entries: HashMap<SessionKey, Entry>,
    expired: u64,
    evicted: u64,
    connection_failures: u64,
    capacity_rejections: u64,
}

pub(super) struct Cache {
    state: Mutex<State>,
    capacity: NonZeroUsize,
    idle_timeout: Duration,
}

pub(super) struct Lease<'a> {
    cache: &'a Cache,
    key: SessionKey,
    slot: Slot,
    retired: Vec<Slot>,
}

impl Lease<'_> {
    pub(super) async fn lock(
        &mut self,
        budget: Duration,
    ) -> Result<MutexGuard<'_, Option<Session>>, Elapsed> {
        let retired = std::mem::take(&mut self.retired);
        // Join the session's queue before waiting for stale transports to close.
        let (guard, ()) =
            tokio::join!(biased; timeout(budget, self.slot.lock()), close_slots(retired));
        guard
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let mut state = self.cache.state.lock().expect("session cache");
        let entry = state.entries.get_mut(&self.key).expect("reserved entry");
        entry.reservations -= 1;
        entry.last_used = Instant::now();
        if entry.reservations == 0 && entry.slot.try_lock().expect("idle session lock").is_none() {
            state.entries.remove(&self.key);
        }
    }
}

impl Cache {
    pub(super) fn new(capacity: NonZeroUsize, idle_timeout: Duration) -> Self {
        Self {
            state: Mutex::new(State::default()),
            capacity,
            idle_timeout,
        }
    }

    pub(super) fn reserve(&self, key: SessionKey, server: Server) -> Result<Lease<'_>, Response> {
        {
            let mut state = self.state.lock().expect("session cache");
            let now = Instant::now();
            let mut retired = self.expire(&mut state, now);
            if !state.entries.contains_key(&key) && state.entries.len() >= self.capacity.get() {
                let oldest = state
                    .entries
                    .iter()
                    .filter(|(_, entry)| entry.reservations == 0)
                    .min_by_key(|(key, entry)| (entry.last_used, **key))
                    .map(|(key, _)| *key);
                let Some(oldest) = oldest else {
                    state.capacity_rejections = state.capacity_rejections.saturating_add(1);
                    return Err(Response::error(
                        "session_pool_full",
                        "All MCP sessions are in use; retry when a session becomes idle",
                    ));
                };
                retired.push(state.entries.remove(&oldest).expect("idle entry").slot);
                state.evicted = state.evicted.saturating_add(1);
            }
            let entry = state.entries.entry(key).or_insert_with(|| Entry {
                server,
                slot: Arc::new(SessionMutex::new(None)),
                reservations: 0,
                requests: 0,
                last_used: now,
            });
            entry.reservations += 1;
            entry.requests = entry.requests.saturating_add(1);
            Ok(Lease {
                cache: self,
                key,
                slot: entry.slot.clone(),
                retired,
            })
        }
    }

    pub(super) fn connection_failed(&self) {
        let mut state = self.state.lock().expect("session cache");
        state.connection_failures = state.connection_failures.saturating_add(1);
    }

    pub(super) async fn prune(&self) {
        let retired = self.expire(
            &mut self.state.lock().expect("session cache"),
            Instant::now(),
        );
        close_slots(retired).await;
    }

    fn expire(&self, state: &mut State, now: Instant) -> Vec<Slot> {
        let mut retired = Vec::new();
        state.entries.retain(|_, entry| {
            if entry.reservations == 0 && now.duration_since(entry.last_used) >= self.idle_timeout {
                retired.push(entry.slot.clone());
                false
            } else {
                true
            }
        });
        state.expired = state.expired.saturating_add(retired.len() as u64);
        retired
    }

    pub(super) async fn close(&self) {
        let retired = {
            let mut state = self.state.lock().expect("session cache");
            let mut retired = Vec::new();
            state.entries.retain(|_, entry| {
                if entry.reservations == 0 {
                    retired.push(entry.slot.clone());
                    false
                } else {
                    true
                }
            });
            retired
        };
        close_slots(retired).await;
    }

    pub(super) fn report(&self, running: bool) -> Response {
        let state = self.state.lock().expect("session cache");
        let mut sessions: Vec<_> = state
            .entries
            .values()
            .map(|entry| {
                let active = entry.slot.try_lock().is_err();
                SessionReport {
                    server: entry.server.as_str().into(),
                    state: if active {
                        "active"
                    } else if entry.reservations > 0 {
                        "reserved"
                    } else {
                        "idle"
                    }
                    .into(),
                    last_used_seconds: entry.last_used.elapsed().as_secs(),
                    queued: entry.reservations.saturating_sub(usize::from(active)),
                    requests: entry.requests,
                }
            })
            .collect();
        sessions.sort_unstable_by(|a, b| {
            (
                &a.server,
                &a.state,
                a.last_used_seconds,
                a.queued,
                a.requests,
            )
                .cmp(&(
                    &b.server,
                    &b.state,
                    b.last_used_seconds,
                    b.queued,
                    b.requests,
                ))
        });
        Response::success(json!(Report {
            running,
            capacity: self.capacity.get(),
            idle_timeout_seconds: self.idle_timeout.as_secs(),
            expired: state.expired,
            evicted: state.evicted,
            connection_failures: state.connection_failures,
            capacity_rejections: state.capacity_rejections,
            sessions,
        }))
    }
}

async fn close_slots(slots: Vec<Slot>) {
    let mut tasks = JoinSet::new();
    for slot in slots {
        let session = slot.try_lock().expect("retired idle session").take();
        if let Some(session) = session {
            tasks.spawn(close_session(session));
        }
    }
    while tasks.join_next().await.is_some() {}
}

pub(super) async fn close_session(session: Session) {
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, session.cancel()).await;
}

#[derive(Serialize, Deserialize)]
struct Report {
    running: bool,
    capacity: usize,
    idle_timeout_seconds: u64,
    expired: u64,
    evicted: u64,
    connection_failures: u64,
    capacity_rejections: u64,
    sessions: Vec<SessionReport>,
}

#[derive(Serialize, Deserialize)]
struct SessionReport {
    server: String,
    state: String,
    last_used_seconds: u64,
    queued: usize,
    requests: u64,
}

pub fn print_sessions(response: &Response) -> bool {
    let Some(report) = response
        .result
        .as_ref()
        .and_then(|value| Report::deserialize(value).ok())
    else {
        return false;
    };
    if !report.running {
        println!("Daemon is not running");
        return true;
    }
    println!(
        "{} of {} session slots in use (idle timeout {} s)",
        report.sessions.len(),
        report.capacity,
        report.idle_timeout_seconds
    );
    println!(
        "Expired: {}  Evicted: {}  Connection failures: {}  Capacity rejections: {}",
        report.expired, report.evicted, report.connection_failures, report.capacity_rejections
    );
    for session in report.sessions {
        println!(
            "{}  {}  last use {} s ago  queued {}  requests {}",
            session.server,
            session.state,
            session.last_used_seconds,
            session.queued,
            session.requests
        );
    }
    true
}

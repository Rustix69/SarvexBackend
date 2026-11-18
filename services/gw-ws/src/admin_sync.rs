//! Feeds the admin panel from the WebSocket gateway: connection counts per user per day, and the set
//! of suspended users (refused on connect, disconnected within 30 seconds).

use chrono::{NaiveDate, Utc};
use sqlx::PgPool;
use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, OnceLock, RwLock},
    time::{Duration, Instant},
};

const FLUSH_EVERY: Duration = Duration::from_secs(5);
const MAX_KEYS: usize = 100_000;

#[derive(Default, Clone, Copy)]
struct Stats {
    connections: i64,
    max_concurrent: i32,
    total_seconds: i64,
}

#[derive(Default)]
struct Shared {
    pending: Mutex<HashMap<(String, NaiveDate), Stats>>,
    current: Mutex<HashMap<String, i32>>,
    blocked: RwLock<HashSet<String>>,
}

fn shared() -> &'static Shared {
    static SHARED: OnceLock<Shared> = OnceLock::new();
    SHARED.get_or_init(Shared::default)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn is_blocked(user_id: &str) -> bool {
    shared()
        .blocked
        .read()
        .map(|set| set.contains(user_id))
        .unwrap_or(false)
}

/// One open socket. Counts a connection for a user once they are known (at upgrade or after an
/// `auth` command) and adds the time they stayed when the socket closes.
pub struct Session {
    user: Option<String>,
    since: Instant,
}

impl Session {
    pub fn new(user: Option<&str>) -> Self {
        let mut session = Self {
            user: None,
            since: Instant::now(),
        };
        if let Some(user) = user {
            session.attach(user);
        }
        session
    }

    /// The user this socket turned out to be (first `auth` command on an anonymous socket).
    pub fn attach(&mut self, user: &str) {
        if self.user.as_deref() == Some(user) {
            return;
        }
        self.finish();
        self.user = Some(user.to_owned());
        self.since = Instant::now();
        let now = Utc::now().date_naive();
        let concurrent = {
            let mut current = lock(&shared().current);
            let n = current.entry(user.to_owned()).or_insert(0);
            *n += 1;
            *n
        };
        let mut pending = lock(&shared().pending);
        let key = (user.to_owned(), now);
        if pending.len() >= MAX_KEYS && !pending.contains_key(&key) {
            return;
        }
        let stats = pending.entry(key).or_default();
        stats.connections += 1;
        stats.max_concurrent = stats.max_concurrent.max(concurrent);
    }

    fn finish(&mut self) {
        let Some(user) = self.user.take() else { return };
        let seconds = self.since.elapsed().as_secs() as i64;
        {
            let mut current = lock(&shared().current);
            if let Some(n) = current.get_mut(&user) {
                *n -= 1;
                if *n <= 0 {
                    current.remove(&user);
                }
            }
        }
        let mut pending = lock(&shared().pending);
        let key = (user, Utc::now().date_naive());
        if pending.len() >= MAX_KEYS && !pending.contains_key(&key) {
            return;
        }
        pending.entry(key).or_default().total_seconds += seconds;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.finish();
    }
}

pub fn spawn(pool: PgPool) {
    tokio::spawn(flush_loop(pool.clone()));
    tokio::spawn(blocked_loop(pool));
}

async fn flush_loop(pool: PgPool) {
    let mut ticker = tokio::time::interval(FLUSH_EVERY);
    loop {
        ticker.tick().await;
        let drained: Vec<((String, NaiveDate), Stats)> = lock(&shared().pending).drain().collect();
        if drained.is_empty() {
            continue;
        }
        let users: Vec<String> = drained.iter().map(|((u, _), _)| u.clone()).collect();
        let dates: Vec<NaiveDate> = drained.iter().map(|((_, d), _)| *d).collect();
        let connections: Vec<i64> = drained.iter().map(|(_, s)| s.connections).collect();
        let maxes: Vec<i32> = drained.iter().map(|(_, s)| s.max_concurrent).collect();
        let seconds: Vec<i64> = drained.iter().map(|(_, s)| s.total_seconds).collect();
        let result = sqlx::query(
            "INSERT INTO admin.ws_sessions_daily (user_id, usage_date, connections, max_concurrent, total_seconds) \
             SELECT * FROM UNNEST($1::text[], $2::date[], $3::bigint[], $4::int[], $5::bigint[]) \
             ON CONFLICT (user_id, usage_date) DO UPDATE SET \
               connections = admin.ws_sessions_daily.connections + EXCLUDED.connections, \
               max_concurrent = GREATEST(admin.ws_sessions_daily.max_concurrent, EXCLUDED.max_concurrent), \
               total_seconds = admin.ws_sessions_daily.total_seconds + EXCLUDED.total_seconds",
        )
        .bind(&users)
        .bind(&dates)
        .bind(&connections)
        .bind(&maxes)
        .bind(&seconds)
        .execute(&pool)
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, rows = drained.len(), "ws usage flush failed; keeping the counts for the next try");
            let mut pending = lock(&shared().pending);
            for (key, back) in drained {
                if let Some(s) = pending.get_mut(&key) {
                    s.connections += back.connections;
                    s.total_seconds += back.total_seconds;
                    s.max_concurrent = s.max_concurrent.max(back.max_concurrent);
                } else if pending.len() < MAX_KEYS {
                    pending.insert(key, back);
                }
            }
        }
    }
}

async fn blocked_loop(pool: PgPool) {
    let every = std::env::var("ADMIN_SYNC_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v >= 1)
        .unwrap_or(10);
    let mut ticker = tokio::time::interval(Duration::from_secs(every));
    loop {
        ticker.tick().await;
        match sqlx::query_scalar::<_, String>(
            "SELECT user_id FROM auth.users WHERE status <> 'ACTIVE'",
        )
        .fetch_all(&pool)
        .await
        {
            Ok(users) => {
                if let Ok(mut set) = shared().blocked.write() {
                    *set = users.into_iter().collect();
                }
            }
            // Fail static: keep the last known list.
            Err(error) => {
                tracing::warn!(%error, "could not refresh blocked users; keeping the last list")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_counts_one_connection_its_peak_and_its_time() {
        let user = format!("u_ws_{}", uuid_like());
        let today = Utc::now().date_naive();
        let a = Session::new(Some(&user));
        let b = Session::new(Some(&user));
        {
            let pending = lock(&shared().pending);
            let s = pending[&(user.clone(), today)];
            assert_eq!((s.connections, s.max_concurrent), (2, 2));
        }
        drop(a);
        drop(b);
        assert!(
            !lock(&shared().current).contains_key(&user),
            "nobody left connected"
        );
        let pending = lock(&shared().pending);
        assert_eq!(pending[&(user, today)].connections, 2);
    }

    #[test]
    fn an_anonymous_socket_counts_only_after_it_authenticates() {
        let user = format!("u_ws_{}", uuid_like());
        let today = Utc::now().date_naive();
        let mut session = Session::new(None);
        assert!(!lock(&shared().pending).contains_key(&(user.clone(), today)));
        session.attach(&user);
        session.attach(&user); // the same user again is not another connection
        assert_eq!(lock(&shared().pending)[&(user, today)].connections, 1);
    }

    fn uuid_like() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    }
}

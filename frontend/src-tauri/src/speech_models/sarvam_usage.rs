//! AIWAH: local usage of the Sarvam keys compiled into this build. Sarvam has no API for
//! remaining credits or usage, so the app counts what it sends: audio minutes this month and
//! in total, requests, the last status per key, and an estimated cost.

use super::sarvam::{self, KeyPool, Status, UsageEvent, INR_PER_MINUTE};
use serde::Serialize;
use sqlx::SqlitePool;

fn month_now() -> String {
    chrono::Local::now().format("%Y-%m").to_string()
}

/// Add one request's effect to its key's row.
pub async fn record(pool: &SqlitePool, e: &UsageEvent) {
    let res = sqlx::query(
        "INSERT INTO aiwah_sarvam_usage (key_tail, total_seconds, month, month_seconds, requests, last_status, last_at)
         VALUES (?, ?, ?, ?, 1, ?, ?)
         ON CONFLICT(key_tail) DO UPDATE SET
           total_seconds = total_seconds + excluded.total_seconds,
           month_seconds = CASE WHEN month = excluded.month THEN month_seconds + excluded.month_seconds ELSE excluded.month_seconds END,
           month = excluded.month,
           requests = requests + 1,
           last_status = excluded.last_status,
           last_at = excluded.last_at",
    )
    .bind(&e.key_tail)
    .bind(e.seconds)
    .bind(month_now())
    .bind(e.seconds)
    .bind(e.status.as_str())
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(pool)
    .await;
    if let Err(err) = res {
        log::warn!("Could not store Sarvam usage: {}", err);
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KeyUsage {
    /// "Key 1 · …abcd"
    pub label: String,
    pub month_minutes: f64,
    pub total_minutes: f64,
    pub requests: i64,
    /// ok | no_credits | invalid | rate_limited, or null before the first request
    pub status: Option<String>,
    pub last_used: Option<String>,
    pub month_cost_inr: f64,
    pub total_cost_inr: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    /// This build has at least one Sarvam key.
    pub configured: bool,
    pub price_per_minute_inr: f64,
    pub keys: Vec<KeyUsage>,
    pub month_minutes: f64,
    pub total_minutes: f64,
    pub month_cost_inr: f64,
    pub total_cost_inr: f64,
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

pub async fn report(db: &SqlitePool, keys: &KeyPool) -> UsageReport {
    type Row = (String, f64, String, f64, i64, Option<String>, Option<String>);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT key_tail, total_seconds, month, month_seconds, requests, last_status, last_at FROM aiwah_sarvam_usage",
    )
    .fetch_all(db)
    .await
    .unwrap_or_default();
    let month = month_now();
    let mut out = Vec::new();
    for (i, (tail, label)) in keys.labels().into_iter().enumerate() {
        let row = rows.iter().find(|r| r.0 == tail);
        let (total_s, month_s, requests, stored_status, last_at) = match row {
            Some((_, t, m, ms, rq, st, at)) => (*t, if *m == month { *ms } else { 0.0 }, *rq, st.clone(), at.clone()),
            None => (0.0, 0.0, 0, None, None),
        };
        // What this session learned beats what was stored on an earlier run.
        let status = keys.session_status(i).map(|s: Status| s.as_str().to_string()).or(stored_status);
        let (month_min, total_min) = (month_s / 60.0, total_s / 60.0);
        out.push(KeyUsage {
            label,
            month_minutes: round2(month_min),
            total_minutes: round2(total_min),
            requests,
            status,
            last_used: last_at,
            month_cost_inr: round2(month_min * INR_PER_MINUTE),
            total_cost_inr: round2(total_min * INR_PER_MINUTE),
        });
    }
    let sum = |f: fn(&KeyUsage) -> f64| round2(out.iter().map(f).sum());
    UsageReport {
        configured: !keys.is_empty(),
        price_per_minute_inr: sarvam::INR_PER_MINUTE,
        month_minutes: sum(|k| k.month_minutes),
        total_minutes: sum(|k| k.total_minutes),
        month_cost_inr: sum(|k| k.month_cost_inr),
        total_cost_inr: sum(|k| k.total_cost_inr),
        keys: out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn db() -> SqlitePool {
        let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::query(include_str!("../../migrations/20261212000000_aiwah_sarvam_usage.sql")).execute(&pool).await.unwrap();
        pool
    }

    fn ev(tail: &str, status: Status, seconds: f64) -> UsageEvent {
        UsageEvent { key_tail: tail.into(), status, seconds }
    }

    #[tokio::test]
    async fn usage_accumulates_per_key_and_never_stores_the_key() {
        let pool = db().await;
        record(&pool, &ev("1111", Status::Ok, 30.0)).await;
        record(&pool, &ev("1111", Status::Ok, 90.0)).await;
        record(&pool, &ev("1111", Status::RateLimited, 0.0)).await;
        record(&pool, &ev("2222", Status::NoCredits, 0.0)).await;
        let keys = KeyPool::new(vec!["secret-key-1111".into(), "secret-key-2222".into(), "secret-key-3333".into()]);
        let r = report(&pool, &keys).await;
        assert!(r.configured);
        assert_eq!(r.keys.len(), 3);
        assert_eq!(r.keys[0].label, "Key 1 \u{b7} \u{2026}1111");
        assert_eq!(r.keys[0].month_minutes, 2.0);
        assert_eq!(r.keys[0].requests, 3);
        assert_eq!(r.keys[0].status.as_deref(), Some("rate_limited"));
        assert_eq!(r.keys[0].month_cost_inr, 0.98);
        assert_eq!(r.keys[1].status.as_deref(), Some("no_credits"));
        assert_eq!(r.keys[2].requests, 0);
        assert_eq!(r.keys[2].status, None);
        assert_eq!(r.total_minutes, 2.0);
        let json = serde_json::to_string(&r).unwrap();
        assert!(!json.contains("secret-key"));
    }

    #[tokio::test]
    async fn a_new_month_restarts_the_monthly_counter_only() {
        let pool = db().await;
        sqlx::query("INSERT INTO aiwah_sarvam_usage VALUES ('1111', 600, '2020-01', 600, 5, 'ok', NULL)").execute(&pool).await.unwrap();
        let keys = KeyPool::new(vec!["k-1111".into()]);
        let before = report(&pool, &keys).await;
        assert_eq!((before.keys[0].month_minutes, before.keys[0].total_minutes), (0.0, 10.0));
        record(&pool, &ev("1111", Status::Ok, 60.0)).await;
        let after = report(&pool, &keys).await;
        assert_eq!((after.keys[0].month_minutes, after.keys[0].total_minutes), (1.0, 11.0));
    }

    #[tokio::test]
    async fn no_keys_means_not_configured() {
        let r = report(&db().await, &KeyPool::new(vec![])).await;
        assert!(!r.configured);
        assert!(r.keys.is_empty());
    }
}

//! 额度历史（移植自 QuotaPanel `history.go`）：按「账号 + UTC 小时桶」保存成功快照，同小时取峰值。

use crate::quota::migrations::{hour_bucket, migrate};
use crate::quota::types::{Snapshot, Status, WindowStatus};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

pub const HISTORY_RETENTION_SECS: i64 = 30 * 24 * 3600;
pub const HISTORY_DEFAULT_DAYS: i64 = 30;
pub const HISTORY_MAX_DAYS: i64 = 90;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HistoryWindow {
    pub key: String,
    pub label: String,
    pub percent: f64,
    pub status: String,
    pub reset_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPoint {
    pub captured_at: i64,
    pub status: String,
    pub max_percent: f64,
    pub windows: Vec<HistoryWindow>,
}

fn status_text(status: Status) -> &'static str {
    match status {
        Status::Ok => "ok",
        Status::Warning => "warning",
        Status::Exceeded => "exceeded",
    }
}

fn window_status_text(status: WindowStatus) -> &'static str {
    match status {
        WindowStatus::Ok => "ok",
        WindowStatus::Warning => "warning",
        WindowStatus::Exceeded | WindowStatus::RateLimited => "exceeded",
    }
}

/// 打开（并在需要时创建/迁移）`dir/quota.db`。
pub fn open(dir: &Path) -> Result<Connection, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("创建数据目录失败: {e}"))?;
    let mut conn =
        Connection::open(dir.join("quota.db")).map_err(|e| format!("打开额度历史库失败: {e}"))?;
    conn.busy_timeout(Duration::from_secs(3))
        .map_err(|e| e.to_string())?;
    migrate(&mut conn)?;
    Ok(conn)
}

/// 一条成功且有窗口的快照 → 历史行（`status` 按本次峰值重算）。
pub fn build_history_row(
    snap: &Snapshot,
    at_secs: i64,
) -> Option<(String, i64, String, f64, String)> {
    if snap.account_id.is_empty() || snap.error.is_some() || snap.stale || snap.windows.is_empty() {
        return None;
    }
    let mut windows = Vec::with_capacity(snap.windows.len());
    let mut max_percent = 0.0_f64;
    for (i, win) in snap.windows.iter().enumerate() {
        windows.push(HistoryWindow {
            key: win.key.clone(),
            label: win.label.clone(),
            percent: win.used_percent,
            status: window_status_text(win.status).to_string(),
            reset_at: win.reset_at.map(|v| v.to_string()).unwrap_or_default(),
        });
        if i == 0 || win.used_percent > max_percent {
            max_percent = win.used_percent;
        }
    }
    let json = serde_json::to_string(&windows).ok()?;
    let status = status_text(Status::normalize(max_percent)).to_string();
    Some((
        snap.account_id.clone(),
        hour_bucket(at_secs),
        status,
        max_percent,
        json,
    ))
}

const UPSERT_SQL: &str = "INSERT INTO quota_history (account_id, captured_at, status, max_percent, windows_json, created_at)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
     ON CONFLICT(account_id, captured_at) DO UPDATE SET
         max_percent = MAX(quota_history.max_percent, excluded.max_percent),
         status = CASE WHEN excluded.max_percent >= quota_history.max_percent THEN excluded.status ELSE quota_history.status END,
         windows_json = CASE WHEN excluded.max_percent >= quota_history.max_percent THEN excluded.windows_json ELSE quota_history.windows_json END";

/// 写入一批快照的小时桶历史（同一事务）。返回写入/更新的行数。
pub fn record_history(
    conn: &mut Connection,
    snapshots: &[Snapshot],
    at_secs: i64,
) -> Result<usize, String> {
    let rows: Vec<_> = snapshots
        .iter()
        .filter_map(|s| build_history_row(s, at_secs))
        .collect();
    if rows.is_empty() {
        return Ok(0);
    }
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    {
        let mut stmt = tx.prepare(UPSERT_SQL).map_err(|e| e.to_string())?;
        for (account_id, captured_at, status, max_percent, windows_json) in &rows {
            stmt.execute(params![
                account_id,
                captured_at,
                status,
                max_percent,
                windows_json,
                at_secs
            ])
            .map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(rows.len())
}

/// 查询某账号最近 `days` 天的历史（默认 30，上限 90，按时间升序）。
pub fn list_history(
    conn: &Connection,
    account_id: &str,
    days: i64,
    at_secs: i64,
) -> Result<Vec<HistoryPoint>, String> {
    if account_id.is_empty() {
        return Ok(Vec::new());
    }
    let days = if days <= 0 {
        HISTORY_DEFAULT_DAYS
    } else {
        days.min(HISTORY_MAX_DAYS)
    };
    let since = at_secs - days * 86400;
    let mut stmt = conn
        .prepare("SELECT captured_at, status, max_percent, windows_json FROM quota_history WHERE account_id = ?1 AND captured_at >= ?2 ORDER BY captured_at ASC")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![account_id, since], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, f64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        let (captured_at, status, max_percent, windows_json) = row.map_err(|e| e.to_string())?;
        let windows: Vec<HistoryWindow> = if windows_json.trim().is_empty() {
            Vec::new()
        } else {
            serde_json::from_str(&windows_json).unwrap_or_default()
        };
        out.push(HistoryPoint {
            captured_at,
            status,
            max_percent,
            windows,
        });
    }
    Ok(out)
}

/// 删除超过保留期的历史，返回删除行数。
pub fn prune_history(
    conn: &Connection,
    at_secs: i64,
    retention_secs: i64,
) -> Result<usize, String> {
    let retention = if retention_secs <= 0 {
        HISTORY_RETENTION_SECS
    } else {
        retention_secs
    };
    conn.execute(
        "DELETE FROM quota_history WHERE captured_at < ?1",
        params![at_secs - retention],
    )
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::types::ErrorCode;
    use crate::quota::types::{ProviderError, QuotaWindow};

    fn snap(account: &str, windows: Vec<QuotaWindow>) -> Snapshot {
        Snapshot {
            account_id: account.into(),
            provider: "openrouter".into(),
            windows,
            ..Default::default()
        }
    }

    fn win(key: &str, percent: f64, status: WindowStatus, reset_at: Option<i64>) -> QuotaWindow {
        QuotaWindow {
            key: key.into(),
            label: "5 小时".into(),
            used_percent: percent,
            status,
            reset_at,
            ..Default::default()
        }
    }

    #[test]
    fn records_peak_per_hour_and_skips_error_stale_empty() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn).unwrap();
        let at = 1_763_000_900;
        assert_eq!(
            record_history(
                &mut conn,
                &[snap("a", vec![win("5h", 20.0, WindowStatus::Ok, Some(1))])],
                at
            )
            .unwrap(),
            1
        );
        assert_eq!(
            record_history(
                &mut conn,
                &[snap(
                    "a",
                    vec![win("5h", 85.0, WindowStatus::Warning, Some(1))]
                )],
                at + 100
            )
            .unwrap(),
            1
        );
        // 较低值不覆盖峰值
        assert_eq!(
            record_history(
                &mut conn,
                &[snap("a", vec![win("5h", 5.0, WindowStatus::Ok, Some(1))])],
                at + 200
            )
            .unwrap(),
            1
        );
        let points = list_history(&conn, "a", 1, at + 3600).unwrap();
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].max_percent, 85.0);
        assert_eq!(points[0].status, "warning");
        assert_eq!(points[0].windows[0].percent, 85.0);
        assert_eq!(points[0].windows[0].status, "warning");
        assert_eq!(points[0].windows[0].reset_at, "1");
        assert_eq!(points[0].captured_at, hour_bucket(at));

        // 错误 / stale / 无窗口 / 空账号 不写
        let mut errored = snap("a", vec![win("5h", 99.0, WindowStatus::Warning, None)]);
        errored.error = Some(ProviderError::new(ErrorCode::NetworkError));
        let mut stale = snap("a", vec![win("5h", 99.0, WindowStatus::Warning, None)]);
        stale.stale = true;
        let rows = record_history(
            &mut conn,
            &[
                errored,
                stale,
                snap("a", vec![]),
                snap("", vec![win("5h", 99.0, WindowStatus::Warning, None)]),
            ],
            at,
        )
        .unwrap();
        assert_eq!(rows, 0);
        assert_eq!(
            list_history(&conn, "a", 1, at + 3600).unwrap()[0].max_percent,
            85.0
        );
    }

    #[test]
    fn equal_peak_updates_windows_json_and_max_over_100_is_exceeded() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn).unwrap();
        let at = 1_763_000_000;
        record_history(
            &mut conn,
            &[snap(
                "a",
                vec![win("5h", 100.0, WindowStatus::Exceeded, None)],
            )],
            at,
        )
        .unwrap();
        record_history(
            &mut conn,
            &[snap(
                "a",
                vec![
                    win("5h", 100.0, WindowStatus::Ok, None),
                    win("w", 100.0, WindowStatus::Ok, None),
                ],
            )],
            at + 10,
        )
        .unwrap();
        let p = &list_history(&conn, "a", 1, at + 3600).unwrap()[0];
        assert_eq!(p.status, "exceeded");
        assert_eq!(p.windows.len(), 2, "equal peak overwrites windows_json");
    }

    #[test]
    fn list_window_days_clamp_and_prune() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn).unwrap();
        let now = 1_763_000_000i64;
        record_history(
            &mut conn,
            &[snap("a", vec![win("5h", 10.0, WindowStatus::Ok, None)])],
            now - 40 * 86400,
        )
        .unwrap();
        record_history(
            &mut conn,
            &[snap("a", vec![win("5h", 20.0, WindowStatus::Ok, None)])],
            now - 2 * 86400,
        )
        .unwrap();
        record_history(
            &mut conn,
            &[snap("a", vec![win("5h", 30.0, WindowStatus::Ok, None)])],
            now,
        )
        .unwrap();
        assert_eq!(
            list_history(&conn, "a", 0, now).unwrap().len(),
            2,
            "default 30 days excludes 40-day-old row"
        );
        assert_eq!(list_history(&conn, "a", 90, now).unwrap().len(), 3);
        assert!(list_history(&conn, "a", 1, now).unwrap().len() == 1);
        assert!(list_history(&conn, "missing", 30, now).unwrap().is_empty());
        assert_eq!(
            prune_history(&conn, now, 0).unwrap(),
            1,
            "40-day-old row pruned by 30-day retention"
        );
        assert_eq!(list_history(&conn, "a", 90, now).unwrap().len(), 2);
    }

    #[test]
    fn open_creates_migrated_database_file() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(dir.path()).unwrap();
        assert_eq!(crate::quota::migrations::schema_version(&conn).unwrap(), 1);
        assert!(dir.path().join("quota.db").is_file());
    }
}

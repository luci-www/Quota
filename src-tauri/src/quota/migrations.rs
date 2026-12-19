//! 额度历史（`quota_history` 小时桶）与 schema 版本化迁移（M1-03）。
//!
//! 约定：
//! - 版本号存 SQLite `PRAGMA user_version`，同时在 `schema_migrations(version, name, applied_at)` 留一条可审计记录；
//! - 每个迁移在**独立事务**中执行（DDL + 迁移记录 + 版本号写入同一事务），失败自动 ROLLBACK；
//! - `migrate()` 幂等：已应用的版本直接跳过，可重复调用；新版本只追加到 `MIGRATIONS` 末尾，不改历史条目。

use rusqlite::Connection;

/// 一条版本化迁移：`version` 严格递增。
pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

/// 全部迁移（按 version 升序）。
pub const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    name: "quota_history_hourly",
    // 字段语义对齐 QuotaPanel `QuotaHistory`：captured_at 为小时桶起点（UTC epoch 秒，3600 的整数倍）；
    // 同一账户同一小时只保留一行（UNIQUE），重复写入用 upsert 取更高峰值（max_percent / status）。
    sql: "
            CREATE TABLE IF NOT EXISTS quota_history (
                id           INTEGER PRIMARY KEY AUTOINCREMENT,
                account_id   TEXT    NOT NULL,
                captured_at  INTEGER NOT NULL,
                status       TEXT    NOT NULL,
                max_percent  REAL    NOT NULL,
                windows_json TEXT    NOT NULL,
                created_at   INTEGER NOT NULL,
                UNIQUE(account_id, captured_at)
            );
            CREATE INDEX IF NOT EXISTS idx_quota_history_account_time
                ON quota_history(account_id, captured_at);
        ",
}];

/// 当前 schema 版本（SQLite `user_version`，新建库为 0）。
pub fn schema_version(conn: &Connection) -> Result<i64, String> {
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|e| format!("读取数据库版本失败: {e}"))
}

/// 应用所有未执行的迁移到 `conn`。
pub fn migrate(conn: &mut Connection) -> Result<(), String> {
    apply(conn, MIGRATIONS)
}

fn apply(conn: &mut Connection, migrations: &[Migration]) -> Result<(), String> {
    let mut current = schema_version(conn)?;
    for migration in migrations {
        if migration.version <= current {
            continue;
        }
        let tx = conn
            .transaction()
            .map_err(|e| format!("开启迁移事务失败({}): {e}", migration.name))?;
        // 迁移记录表：与迁移本体、版本号写入同一个事务，失败一起回滚。
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version    INTEGER PRIMARY KEY,
                name       TEXT    NOT NULL,
                applied_at INTEGER NOT NULL
            );",
        )
        .map_err(|e| format!("创建迁移记录表失败({}): {e}", migration.name))?;
        tx.execute_batch(migration.sql)
            .map_err(|e| format!("迁移 {} 失败: {e}", migration.name))?;
        tx.execute(
            "INSERT OR REPLACE INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![migration.version, migration.name, chrono::Utc::now().timestamp()],
        )
        .map_err(|e| format!("写入迁移记录失败({}): {e}", migration.name))?;
        tx.pragma_update(None, "user_version", migration.version)
            .map_err(|e| format!("写入数据库版本失败({}): {e}", migration.name))?;
        tx.commit()
            .map_err(|e| format!("提交迁移失败({}): {e}", migration.name))?;
        current = migration.version;
    }
    Ok(())
}

/// 把时间戳规整到小时桶（UTC 整点，epoch 秒）。
pub fn hour_bucket(epoch_seconds: i64) -> i64 {
    epoch_seconds - epoch_seconds.rem_euclid(3600)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    fn memory() -> Connection {
        Connection::open_in_memory().expect("open in-memory sqlite")
    }

    fn table_exists(conn: &Connection, name: &str) -> bool {
        conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
            params![name],
            |row| row.get::<_, i64>(0),
        )
        .map(|n| n > 0)
        .unwrap_or(false)
    }

    #[test]
    fn fresh_db_migrates_to_latest_and_creates_quota_history() {
        let mut conn = memory();
        assert_eq!(schema_version(&conn).unwrap(), 0);
        migrate(&mut conn).expect("migrate");
        let latest = MIGRATIONS.last().map(|m| m.version).unwrap_or(0);
        assert_eq!(schema_version(&conn).unwrap(), latest);
        assert!(table_exists(&conn, "quota_history"));
        assert!(table_exists(&conn, "schema_migrations"));
        let recorded: Vec<(i64, String)> = conn
            .prepare("SELECT version, name FROM schema_migrations ORDER BY version")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            recorded,
            MIGRATIONS
                .iter()
                .map(|m| (m.version, m.name.to_string()))
                .collect::<Vec<_>>()
        );

        // 列齐全。
        let mut stmt = conn.prepare("PRAGMA table_info(quota_history)").unwrap();
        let cols: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            cols,
            [
                "id",
                "account_id",
                "captured_at",
                "status",
                "max_percent",
                "windows_json",
                "created_at"
            ]
        );
    }

    #[test]
    fn migrate_is_idempotent_and_preserves_data() {
        let mut conn = memory();
        migrate(&mut conn).unwrap();
        let hour = hour_bucket(1_763_000_123);
        assert_eq!(hour % 3600, 0);
        conn.execute(
            "INSERT INTO quota_history (account_id, captured_at, status, max_percent, windows_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params!["acc-1", hour, "ok", 12.5, "[]", 1_763_000_123i64],
        )
        .unwrap();
        // 重复执行不报错、不清数据、不改版本。
        migrate(&mut conn).unwrap();
        migrate(&mut conn).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM quota_history", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
        let recorded: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            recorded,
            MIGRATIONS.len() as i64,
            "re-running migrate must not duplicate records"
        );
        assert_eq!(
            schema_version(&conn).unwrap(),
            MIGRATIONS.last().unwrap().version
        );
    }

    #[test]
    fn unique_account_hour_constraint_and_upsert_keeps_peak() {
        let mut conn = memory();
        migrate(&mut conn).unwrap();
        let hour = hour_bucket(1_763_000_999);
        let insert_sql = "INSERT INTO quota_history (account_id, captured_at, status, max_percent, windows_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(account_id, captured_at) DO UPDATE SET
                 max_percent = MAX(quota_history.max_percent, excluded.max_percent),
                 status = CASE WHEN excluded.max_percent > quota_history.max_percent THEN excluded.status ELSE quota_history.status END,
                 windows_json = CASE WHEN excluded.max_percent > quota_history.max_percent THEN excluded.windows_json ELSE quota_history.windows_json END";
        conn.execute(insert_sql, params!["acc-1", hour, "ok", 20.0, "[1]", 1i64])
            .unwrap();
        conn.execute(
            insert_sql,
            params!["acc-1", hour, "warning", 85.0, "[2]", 2i64],
        )
        .unwrap();
        conn.execute(
            insert_sql,
            params!["acc-1", hour, "exceeded", 110.0, "[3]", 3i64],
        )
        .unwrap();
        conn.execute(insert_sql, params!["acc-1", hour, "ok", 5.0, "[4]", 4i64])
            .unwrap();
        let (status, max_percent, windows_json): (String, f64, String) = conn
            .query_row(
                "SELECT status, max_percent, windows_json FROM quota_history WHERE account_id='acc-1' AND captured_at=?1",
                params![hour],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(status, "exceeded");
        assert_eq!(max_percent, 110.0);
        assert_eq!(windows_json, "[3]");

        // 不同账户同一小时互不冲突。
        conn.execute(insert_sql, params!["acc-2", hour, "ok", 1.0, "[]", 5i64])
            .unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM quota_history", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn failed_migration_rolls_back_its_own_changes_and_keeps_prior_version() {
        let mut conn = memory();
        let script = [
            Migration {
                version: 1,
                name: "ok_first",
                sql: "CREATE TABLE first_table (n INTEGER);",
            },
            Migration {
                version: 2,
                name: "broken_second",
                sql: "CREATE TABLE second_table (n INTEGER); INSERT INTO no_such_table VALUES (1);",
            },
            Migration {
                version: 3,
                name: "never_reached",
                sql: "CREATE TABLE third_table (n INTEGER);",
            },
        ];
        let err = apply(&mut conn, &script).unwrap_err();
        assert!(err.contains("broken_second"), "err = {err}");
        // 版本停在 1：第一条已提交，失败的第二条回滚（second_table 不存在），第三条未执行。
        assert_eq!(schema_version(&conn).unwrap(), 1);
        assert!(table_exists(&conn, "first_table"));
        assert!(
            !table_exists(&conn, "second_table"),
            "partial DDL in broken migration must roll back"
        );
        assert!(!table_exists(&conn, "third_table"));
        let recorded: Vec<i64> = conn
            .prepare("SELECT version FROM schema_migrations ORDER BY version")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            recorded,
            vec![1],
            "only the committed migration may be recorded"
        );
    }

    #[test]
    fn migrations_are_strictly_increasing_and_skipped_when_already_applied() {
        let mut prev = 0;
        for m in MIGRATIONS {
            assert!(
                m.version > prev,
                "migration version must increase: {} after {prev}",
                m.version
            );
            prev = m.version;
        }
        let mut conn = memory();
        // 已处于更高版本（模拟回退旧二进制）时不执行任何迁移、不降级版本。
        conn.pragma_update(None, "user_version", 99).unwrap();
        migrate(&mut conn).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), 99);
        assert!(!table_exists(&conn, "quota_history"));
    }

    #[test]
    fn hour_bucket_truncates_into_utc_hours() {
        assert_eq!(hour_bucket(0), 0);
        assert_eq!(hour_bucket(3599), 0);
        assert_eq!(hour_bucket(3600), 3600);
        assert_eq!(
            hour_bucket(1_763_000_123),
            1_763_000_123 - 1_763_000_123 % 3600
        );
    }
}

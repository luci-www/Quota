//! M3：新增的 12 家本机 CLI / 桌面端用量来源解析（与 `usage.rs` 现有 5 家并列）。
//!
//! 本机实测（2026-12-19，Windows）：
//! - Qwen Code：`~/.qwen/usage/token-usage-YYYY-MM.jsonl` 字段齐全 → 直接接入；
//! - ZCode CLI：`~/.zcode/cli/db/db.sqlite` → 见 `database.rs`（id=`zcode-cli`）；
//! - ZCode 桌面端：`~/.zcode/v2/tasks-index.sqlite` 无 token 账本列，日志也无 token 字段 → 扫描器返回 0 条；
//! - DeepSeek Harness：`~/.dsh/dsh-usage/usage-ledger.json` 仅按日聚合 → 按日接入（无分钟级/首字耗时）；
//! - Qoder CN CLI：`~/.qoder-cn/projects/*/*.jsonl` 的 assistant.message.usage 全为 0 → 解析器可读但本机 0 条有效用量；
//! - CodeBuddy Code：`~/.codebuddy/projects/*/*.jsonl` 的 function_call/message `message.usage` → 直接接入；
//! - Kimi / MiniMax / MiMo / TRAE / 豆包 / Deep Code：本机无样例，采用**通用容错解析**（同时识别 OpenAI 与 Anthropic 两种 usage 字段），
//!   **实机未实测**，仅合成样例 + 表驱动单测通过。

use super::*;
use chrono::{Local, NaiveDate, TimeZone};

fn ms_from_any(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_i64() {
        return Some(if n.abs() < 100_000_000_000 {
            n * 1000
        } else {
            n
        });
    }
    if let Some(f) = v.as_f64() {
        let n = f as i64;
        return Some(if n.abs() < 100_000_000_000 {
            n * 1000
        } else {
            n
        });
    }
    let s = v.as_str()?;
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.timestamp_millis())
}

fn non_empty<'a>(value: &'a Value, keys: &[&str]) -> &'a str {
    for key in keys {
        if let Some(s) = value[*key].as_str() {
            if !s.trim().is_empty() {
                return s;
            }
        }
    }
    ""
}

fn num(value: &Value, keys: &[&str]) -> Option<u64> {
    for key in keys {
        if let Some(v) = value.get(*key) {
            return v.as_u64().filter(|n| *n < 1 << 53);
        }
    }
    None
}

/// Qwen Code：每行一次调用。
fn qwen(source: &mut Source, record: &Value) -> Option<()> {
    let at = ms_from_any(&record["timestamp"])?;
    let usage = counts(
        record,
        ["inputTokens", "outputTokens", "cachedTokens", "totalTokens"],
    )?;
    let [input, output, read, total] = usage;
    let total = if total > 0 { total } else { input + output };
    let session = text(&record["sessionId"]).to_owned();
    let row = Row {
        session_tag: session_tag(&session),
        provider: "qwen".into(),
        project: String::new(),
        model: text(&record["model"]).into(),
        at,
        input,
        output,
        read,
        write: 0,
        total,
        duration: record["apiDurationMs"].as_i64().filter(|v| *v > 0),
        first: None,
    };
    let id = record["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| format!("{}:{}", session, at));
    source.put(id, row);
    Some(())
}

/// Qoder CN CLI：Anthropic Messages 风格（`type=assistant`，`message.usage`，input 不含缓存分项）。
/// 本机实测 assistant 行的 usage 常为全 0，真正的消耗记录在
/// `type=system / subtype=compact_boundary / compactUsage`（上下文压缩请求）里。
fn qoder(source: &mut Source, record: &Value) -> Option<()> {
    let msg = &record["message"];
    let compact = text(&record["type"]) == "system" && record["compactUsage"].is_object();
    if !compact && text(&record["type"]) != "assistant" {
        return Some(());
    }
    let usage = if compact {
        &record["compactUsage"]
    } else {
        &msg["usage"]
    };
    if !usage.is_object() {
        return Some(());
    }
    let at = ms_from_any(&record["timestamp"])?;
    let [raw_input, output, read, write] = counts(
        usage,
        [
            "input_tokens",
            "output_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
        ],
    )?;
    let input = raw_input + read + write;
    let total = input + output;
    if total == 0 {
        return Some(());
    }
    let session = non_empty(record, &["sessionId"]);
    let model = if compact {
        let m = non_empty(&record["compactMetadata"], &["model"]);
        if m.is_empty() {
            "context-compact"
        } else {
            m
        }
    } else {
        text(&msg["model"])
    };
    let row = Row {
        session_tag: session_tag(session),
        provider: "qoder-cn".into(),
        project: project(non_empty(record, &["cwd"])),
        model: model.into(),
        at,
        input,
        output,
        read,
        write,
        total,
        duration: None,
        first: None,
    };
    let id = if compact {
        non_empty(record, &["uuid"]).to_owned()
    } else {
        let id = non_empty(msg, &["id"]).to_owned();
        if id.is_empty() {
            non_empty(record, &["uuid"]).to_owned()
        } else {
            id
        }
    };
    let id = if id.is_empty() {
        format!("{}:{}:compact", session, at)
    } else {
        id
    };
    source.put(id, row);
    Some(())
}

/// CodeBuddy Code：`function_call` / `message` 行携带 `message.usage`（OpenAI 风格，input 含 cache_read）。
fn codebuddy(source: &mut Source, record: &Value) -> Option<()> {
    let msg = &record["message"];
    let usage = if msg["usage"].is_object() {
        &msg["usage"]
    } else if record["usage"].is_object() {
        &record["usage"]
    } else {
        return Some(());
    };
    let at = ms_from_any(&record["timestamp"])?;
    let [input, output, total, read] = counts(
        usage,
        [
            "input_tokens",
            "output_tokens",
            "total_tokens",
            "cache_read_input_tokens",
        ],
    )?;
    let total = if total > 0 { total } else { input + output };
    if total == 0 {
        return Some(());
    }
    let session = non_empty(record, &["sessionId"]);
    let pd = &record["providerData"];
    let model = non_empty(pd, &["model", "requestModelName", "requestModelId"]);
    let model = if model.is_empty() {
        non_empty(msg, &["model"])
    } else {
        model
    };
    let row = Row {
        session_tag: session_tag(session),
        provider: "codebuddy".into(),
        project: project(non_empty(record, &["cwd"])),
        model: model.into(),
        at,
        input,
        output,
        read,
        write: 0,
        total,
        duration: None,
        first: None,
    };
    let id = non_empty(pd, &["messageId"]);
    let id = if id.is_empty() {
        non_empty(msg, &["id"])
    } else {
        id
    };
    let id = if id.is_empty() {
        non_empty(record, &["id", "uuid", "callId"])
    } else {
        id
    };
    let id = if id.is_empty() {
        format!("{}:{}", session, at)
    } else {
        id.to_owned()
    };
    source.put(id, row);
    Some(())
}

/// 通用容错解析（Kimi / MiniMax / MiMo / TRAE / Deep Code，本机无样例，实机未实测）。
/// 仅当记录里存在明确的 usage 对象且包含输入/输出 token 字段时采用；同时支持：
/// - OpenAI Chat Completions：`prompt_tokens / completion_tokens / prompt_tokens_details.cached_tokens`（cached 含在 prompt 内）
/// - Anthropic Messages：`input_tokens / output_tokens / cache_read_input_tokens / cache_creation_input_tokens`（input 不含缓存分项）
fn generic(source: &mut Source, provider: &str, record: &Value) -> Option<()> {
    let msg = &record["message"];
    let usage = if msg["usage"].is_object() {
        &msg["usage"]
    } else if record["usage"].is_object() {
        &record["usage"]
    } else {
        return Some(());
    };
    let openai = num(usage, &["prompt_tokens"]).map(|p| {
        (
            p,
            num(usage, &["completion_tokens"]).unwrap_or(0),
            num(usage, &["cached_tokens"])
                .or_else(|| num(&usage["prompt_tokens_details"], &["cached_tokens"]))
                .unwrap_or(0),
        )
    });
    let anthropic = num(usage, &["input_tokens"]).map(|i| {
        (
            i,
            num(usage, &["output_tokens"]).unwrap_or(0),
            num(usage, &["cache_read_input_tokens"]).unwrap_or(0),
            num(usage, &["cache_creation_input_tokens"]).unwrap_or(0),
        )
    });
    let (input, output, read, write, total) = if let Some((p, c, cached)) = openai {
        let total = num(usage, &["total_tokens"])
            .filter(|t| *t > 0)
            .unwrap_or(p + c);
        (p, c, cached, 0, total)
    } else if let Some((i, o, r, w)) = anthropic {
        let input = i + r + w;
        let total = num(usage, &["total_tokens"])
            .filter(|t| *t > 0)
            .unwrap_or(input + o);
        (input, o, r, w, total)
    } else {
        return Some(());
    };
    if total == 0 {
        return Some(());
    }
    let at = ms_from_any(&record["timestamp"]).or_else(|| ms_from_any(&msg["timestamp"]));
    let Some(at) = at else {
        return Some(());
    };
    let session = non_empty(record, &["sessionId", "session_id"]);
    let model = non_empty(msg, &["model"]).to_owned();
    let model = if model.is_empty() {
        non_empty(record, &["model"]).to_owned()
    } else {
        model
    };
    let row = Row {
        session_tag: if session.is_empty() {
            0
        } else {
            session_tag(session)
        },
        provider: provider.into(),
        project: project(non_empty(record, &["cwd"])),
        model,
        at,
        input,
        output,
        read,
        write,
        total,
        duration: num(usage, &["duration_ms"]).map(|v| v as i64),
        first: num(usage, &["first_token_ms"]).map(|v| v as i64),
    };
    let id = non_empty(msg, &["id"]);
    let id = if id.is_empty() {
        non_empty(record, &["id", "uuid"])
    } else {
        id
    };
    let id = if id.is_empty() {
        format!("{}:{}", session, at)
    } else {
        id.to_owned()
    };
    source.put(id, row);
    Some(())
}

/// M3 新增 provider 的统一入口；返回 None 表示该行格式无效（计入读取异常）。
pub(super) fn record(source: &mut Source, provider: &str, record: &Value) -> Option<()> {
    match provider {
        "qwen" => qwen(source, record),
        "qoder-cn" => qoder(source, record),
        "codebuddy" => codebuddy(source, record),
        "kimi" | "minimax" | "mimo" | "trae" | "deepcode" => generic(source, provider, record),
        _ => None,
    }
}

fn local_midnight_ms(day: NaiveDate) -> Option<i64> {
    let naive = day.and_hms_opt(0, 0, 0)?;
    Local
        .from_local_datetime(&naive)
        .earliest()
        .map(|d| d.timestamp_millis())
}

/// DeepSeek Harness：`usage-ledger.json` 仅按日聚合（`days → 日期 → 账号 → 模型`）。
pub(super) fn read_dsh(source: &mut Source, path: &Path) -> Result<(), ()> {
    let file = File::open(path).map_err(|_| ())?;
    let ledger: Value = serde_json::from_reader(BufReader::new(file)).map_err(|_| ())?;
    let days = ledger["days"].as_object().ok_or(())?;
    for (date, accounts) in days {
        let Some(day) = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok() else {
            source.errors += 1;
            continue;
        };
        let Some(at) = local_midnight_ms(day) else {
            source.errors += 1;
            continue;
        };
        for (account, models) in accounts.as_object().into_iter().flatten() {
            for (model, usage) in models.as_object().into_iter().flatten() {
                if !usage.is_object() {
                    source.errors += 1;
                    continue;
                }
                let [raw_input, output, read, write, reasoning] = counts(
                    usage,
                    [
                        "inputTokens",
                        "outputTokens",
                        "cacheReadTokens",
                        "cacheWriteTokens",
                        "reasoningTokens",
                    ],
                )
                .unwrap_or([0; 5]);
                // DSH 账本的 inputTokens 不含缓存分项；reasoningTokens 若大于 outputTokens 则视为独立输出。
                let input = raw_input + read + write;
                let output = output.max(reasoning);
                let total = input + output;
                if total == 0 {
                    continue;
                }
                let row = Row {
                    provider: "dsh".into(),
                    project: account.clone(),
                    model: model.clone(),
                    at,
                    input,
                    output,
                    read,
                    write,
                    total,
                    ..Default::default()
                };
                source.put(format!("{date}:{account}:{model}"), row);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rows(source: &Source) -> Vec<&Row> {
        let mut list: Vec<&Row> = source.events.values().map(|r| r.as_ref()).collect();
        list.sort_by_key(|r| r.at);
        list
    }

    #[test]
    fn qwen_usage_line_maps_tokens_and_duration() {
        let mut source = Source::default();
        let line = json!({"schemaVersion":1,"id":"call-1","timestamp":"2026-12-17T08:58:40.151Z","sessionId":"s1",
            "model":"qwen3.8-max","inputTokens":8085,"outputTokens":69,"cachedTokens":12,"thoughtsTokens":66,
            "totalTokens":8154,"apiDurationMs":2831});
        record(&mut source, "qwen", &line).unwrap();
        let list = rows(&source);
        assert_eq!(list.len(), 1);
        let r = list[0];
        assert_eq!(
            (r.provider.as_str(), r.model.as_str(), r.total),
            ("qwen", "qwen3.8-max", 8154)
        );
        assert_eq!((r.input, r.output, r.read, r.write), (8085, 69, 12, 0));
        assert_eq!((r.duration, r.first), (Some(2831), None));
        assert_eq!(r.session_tag, session_tag("s1"));
        assert_eq!(
            r.at,
            DateTime::parse_from_rfc3339("2026-12-17T08:58:40.151Z")
                .unwrap()
                .timestamp_millis()
        );
    }

    #[test]
    fn qwen_total_falls_back_when_missing_and_bad_lines_rejected() {
        let mut source = Source::default();
        record(
            &mut source,
            "qwen",
            &json!({"id":"a","timestamp":"2026-12-17T08:00:00Z","inputTokens":10,"outputTokens":5}),
        )
        .unwrap();
        assert_eq!(rows(&source)[0].total, 15);
        // 缺时间戳 → None（计入异常）
        assert!(record(
            &mut source,
            "qwen",
            &json!({"id":"b","inputTokens":1,"outputTokens":1})
        )
        .is_none());
        assert!(record(
            &mut source,
            "qwen",
            &json!({"id":"c","timestamp":"2026-12-17T08:00:00Z","inputTokens":"bad"})
        )
        .is_none());
    }

    #[test]
    fn qoder_anthropic_usage_adds_cache_into_input_and_drops_zero_usage() {
        let mut source = Source::default();
        let base = json!({"type":"assistant","uuid":"u1","timestamp":"2026-12-01T02:00:00Z","cwd":"/work/demo",
            "sessionId":"q1","message":{"id":"msg_1","model":"qwen-max","usage":{"input_tokens":100,"output_tokens":20,"cache_read_input_tokens":50,"cache_creation_input_tokens":5}}});
        record(&mut source, "qoder-cn", &base).unwrap();
        let list = rows(&source);
        assert_eq!(list.len(), 1);
        let r = list[0];
        assert_eq!(r.provider, "qoder-cn");
        assert_eq!(
            (r.input, r.output, r.read, r.write, r.total),
            (155, 20, 50, 5, 175)
        );
        assert_eq!((r.project.as_str(), r.model.as_str()), ("demo", "qwen-max"));
        // 全 0 usage（本机 Qoder CN 现状）不入库
        let zero = json!({"type":"assistant","uuid":"u2","timestamp":"2026-12-01T02:00:00Z","sessionId":"q1","message":{"id":"msg_2","model":"qwen-max","usage":{"input_tokens":0,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}});
        record(&mut source, "qoder-cn", &zero).unwrap();
        assert_eq!(rows(&source).len(), 1);
        // 非 assistant 行忽略
        record(
            &mut source,
            "qoder-cn",
            &json!({"type":"user","message":{"usage":{"input_tokens":1,"output_tokens":1}}}),
        )
        .unwrap();
        assert_eq!(rows(&source).len(), 1);
        // 本机真实格式：assistant usage 全 0，context compact 的 compactUsage 才是有效消耗
        let compact = json!({"type":"system","uuid":"sys_1","subtype":"compact_boundary","timestamp":"2026-12-17T11:21:27.564Z",
            "cwd":"C:\\work\\demo","sessionId":"q2",
            "compactUsage":{"input_tokens":168098,"output_tokens":8138,"cache_creation_input_tokens":0,"cache_read_input_tokens":166959}});
        record(&mut source, "qoder-cn", &compact).unwrap();
        let list = rows(&source);
        assert_eq!(list.len(), 2);
        let c = list
            .iter()
            .find(|r| r.model == "context-compact")
            .expect("compact row");
        assert_eq!(
            (c.input, c.output, c.read, c.total),
            (335057, 8138, 166959, 343195)
        );
        assert_eq!(
            (c.provider.as_str(), c.project.as_str()),
            ("qoder-cn", "demo")
        );
    }

    #[test]
    fn codebuddy_reads_provider_data_model_and_cached_tokens() {
        let mut source = Source::default();
        let line = json!({"id":"f1","timestamp":1797575207288i64,"type":"function_call","cwd":"C:\\work\\app","sessionId":"cb1",
            "providerData":{"messageId":"m1","model":"deepseek-v4.1-flash"},
            "message":{"usage":{"input_tokens":47211,"output_tokens":218,"total_tokens":47429,"cache_read_input_tokens":43776}}});
        record(&mut source, "codebuddy", &line).unwrap();
        let list = rows(&source);
        assert_eq!(list.len(), 1);
        let r = list[0];
        assert_eq!(
            (r.provider.as_str(), r.model.as_str(), r.project.as_str()),
            ("codebuddy", "deepseek-v4.1-flash", "app")
        );
        assert_eq!(
            (r.input, r.output, r.read, r.total),
            (47211, 218, 43776, 47429)
        );
        assert_eq!(r.at, 1797575207288);
        // 同一 messageId 重放保留较大读数，不重复计数
        let mut higher = line.clone();
        higher["message"]["usage"]["total_tokens"] = json!(50000);
        higher["message"]["usage"]["input_tokens"] = json!(49782);
        record(&mut source, "codebuddy", &higher).unwrap();
        assert_eq!(rows(&source).len(), 1);
        assert_eq!(rows(&source)[0].total, 50000);
    }

    #[test]
    fn generic_accepts_openai_and_anthropic_shapes_only_with_usage() {
        let mut source = Source::default();
        // OpenAI Chat Completions 风格：cached_tokens 已包含在 prompt_tokens 内
        record(&mut source, "kimi", &json!({"type":"assistant","id":"k1","timestamp":"2026-12-01T02:00:00.000Z","session_id":"s","model":"kimi-k2",
            "usage":{"prompt_tokens":1000,"completion_tokens":50,"total_tokens":1050,"prompt_tokens_details":{"cached_tokens":400}}})).unwrap();
        // Anthropic 风格
        record(&mut source, "minimax", &json!({"type":"assistant","id":"m1","timestamp":"2026-12-01T03:00:00.000Z","model":"MiniMax-M2",
            "message":{"usage":{"input_tokens":200,"output_tokens":30,"cache_read_input_tokens":100}}})).unwrap();
        // 上下文占用行（无 token 字段）不产生记录
        record(&mut source, "mimo", &json!({"type":"context-usage","timestamp":"2026-12-01T03:00:00Z","contextTokens":1234})).unwrap();
        let list = rows(&source);
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].provider.as_str(), list[0].total), ("kimi", 1050));
        assert_eq!((list[0].read, list[0].input), (400, 1000));
        assert_eq!(
            (
                list[1].provider.as_str(),
                list[1].input,
                list[1].output,
                list[1].read,
                list[1].total
            ),
            ("minimax", 300, 30, 100, 330)
        );
    }

    #[test]
    fn dsh_ledger_buckets_by_local_midnight() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage-ledger.json");
        let ledger = json!({
            "version": 1,
            "days": {
                "2026-10-14": {
                    "deepseek-account": {
                        "deepseek-flash": {
                            "inputTokens": 50024, "outputTokens": 58367, "cacheReadTokens": 4144384,
                            "cacheWriteTokens": 0, "reasoningTokens": 0, "calls": 46, "cost": 0.366379
                        }
                    }
                },
                "2026-13-99": {}
            }
        });
        std::fs::write(&path, ledger.to_string()).unwrap();
        let mut source = Source::default();
        read_dsh(&mut source, &path).unwrap();
        let list = rows(&source);
        assert_eq!(list.len(), 1);
        let r = list[0];
        assert_eq!(
            (r.provider.as_str(), r.model.as_str(), r.project.as_str()),
            ("dsh", "deepseek-flash", "deepseek-account")
        );
        assert_eq!(
            (r.input, r.read, r.write, r.output, r.total),
            (4194408, 4144384, 0, 58367, 4252775)
        );
        let expected = local_midnight_ms(NaiveDate::from_ymd_opt(2026, 10, 14).unwrap()).unwrap();
        assert_eq!(r.at, expected);
        assert_eq!(r.duration, None);
        assert_eq!(source.errors, 1);
    }

    #[test]
    fn scanner_wires_new_provider_roots_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Qwen Code：<root>/usage/token-usage-2026-12.jsonl
        let qwen = root.join("qwen");
        std::fs::create_dir_all(qwen.join("usage")).unwrap();
        std::fs::write(
            qwen.join("usage/token-usage-2026-12.jsonl"),
            [
                json!({"id":"q1","timestamp":"2026-12-17T08:00:00Z","sessionId":"s","model":"qwen3.8-max","inputTokens":100,"outputTokens":10,"cachedTokens":5,"totalTokens":110}),
                json!({"id":"q2","timestamp":"2026-12-17T08:01:00Z","sessionId":"s","model":"qwen3.8-max","inputTokens":200,"outputTokens":20,"totalTokens":220}),
            ]
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n")
                + "\n",
        )
        .unwrap();
        // DeepSeek Harness：<root>/dsh/dsh-usage/usage-ledger.json
        let dsh = root.join("dsh");
        std::fs::create_dir_all(dsh.join("dsh-usage")).unwrap();
        std::fs::write(
            dsh.join("dsh-usage/usage-ledger.json"),
            json!({"days":{"2026-10-14":{"acct":{"deepseek-flash":{"inputTokens":10,"outputTokens":5,"cacheReadTokens":2}}}}}).to_string(),
        )
        .unwrap();
        // CodeBuddy：<root>/codebuddy/projects/<encoded>/<uuid>.jsonl
        let cb = root.join("codebuddy");
        std::fs::create_dir_all(cb.join("projects/demo")).unwrap();
        std::fs::write(
            cb.join("projects/demo/session.jsonl"),
            json!({"type":"function_call","timestamp":1797575207288i64,"cwd":"D:\\work\\demo","sessionId":"s1","providerData":{"messageId":"m1","model":"deepseek-v4.1-flash"},"message":{"usage":{"input_tokens":1000,"output_tokens":50,"total_tokens":1050,"cache_read_input_tokens":600}}}).to_string() + "\n",
        )
        .unwrap();
        // ZCode 桌面端：<root>/zcode-desktop/tasks-index.sqlite（无用量账本 → 0 条，不报错）
        let zd = root.join("zcode-desktop");
        std::fs::create_dir_all(&zd).unwrap();
        let db = rusqlite::Connection::open(zd.join("tasks-index.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE tasks(task_id TEXT); INSERT INTO tasks VALUES('t');")
            .unwrap();
        drop(db);
        // ZCode CLI：<root>/zcode-cli/cli/db/db.sqlite
        let zc = root.join("zcode-cli");
        std::fs::create_dir_all(zc.join("cli/db")).unwrap();
        let db = rusqlite::Connection::open(zc.join("cli/db/db.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE session(id,directory); INSERT INTO session VALUES('s','D:/work/demo');
          CREATE TABLE model_usage(id,session_id,model_id,started_at,input_tokens,output_tokens,cache_read_input_tokens,cache_creation_input_tokens,computed_total_tokens,status,duration_ms,time_to_first_token_ms);
          INSERT INTO model_usage VALUES(1,'s','GLM-5.3',1700000000000,100,10,20,0,110,'completed',500,100);").unwrap();
        drop(db);

        let roots = BTreeMap::from([
            ("qwen".to_string(), qwen),
            ("dsh".to_string(), dsh),
            ("codebuddy".to_string(), cb),
            ("zcode".to_string(), zd),
            ("zcode-cli".to_string(), zc),
        ]);
        let mut scanner = Scanner::default();
        scanner.scan(&roots);
        let mut count = BTreeMap::<String, usize>::new();
        let mut total = BTreeMap::<String, u64>::new();
        for row in &scanner.rows {
            *count.entry(row.provider.clone()).or_default() += 1;
            *total.entry(row.provider.clone()).or_default() += row.total;
        }
        assert_eq!(count.get("qwen"), Some(&2));
        assert_eq!(total.get("qwen"), Some(&330));
        assert_eq!(count.get("dsh"), Some(&1));
        assert_eq!(total.get("dsh"), Some(&17));
        assert_eq!(count.get("codebuddy"), Some(&1));
        assert_eq!(total.get("codebuddy"), Some(&1050));
        assert_eq!(count.get("zcode"), None);
        assert_eq!(count.get("zcode-cli"), Some(&1));
        assert_eq!(total.get("zcode-cli"), Some(&110));
        assert_eq!(scanner.errors, 0);
    }

    #[test]
    #[ignore = "读取本机真实 CLI 目录，仅用于实机冒烟（--ignored --nocapture）"]
    fn real_machine_cli_scan_smoke() {
        let mut scanner = Scanner::default();
        let roots = crate::settings::default_roots();
        scanner.scan(&roots);
        let mut count = BTreeMap::<String, usize>::new();
        let mut total = BTreeMap::<String, u64>::new();
        for row in &scanner.rows {
            *count.entry(row.provider.clone()).or_default() += 1;
            *total.entry(row.provider.clone()).or_default() += row.total;
        }
        eprintln!("REAL_SCAN_COUNT={count:?}");
        eprintln!("REAL_SCAN_TOTAL={total:?}");
        eprintln!("REAL_SCAN_ISSUES={}", scanner.errors);
        assert!(
            count.contains_key("zcode-cli"),
            "本机应至少有 ZCode CLI 库记录"
        );
    }

    #[test]
    fn ms_from_any_normalizes_seconds_and_milliseconds() {
        assert_eq!(ms_from_any(&json!(1700000000)), Some(1_700_000_000_000));
        assert_eq!(ms_from_any(&json!(1797575207288i64)), Some(1797575207288));
        assert_eq!(
            ms_from_any(&json!("2026-12-17T08:58:40.151Z")),
            Some(1_797_497_920_151)
        );
        assert_eq!(ms_from_any(&json!("not-a-time")), None);
    }
}

//! M1：统一额度契约（Account / Provider / Snapshot / ErrorCode）、Provider 注册表、HTTP 与脱敏工具、
//! 以及额度历史 SQLite schema 的版本化迁移。
//!
//! 状态：契约与框架先行；M2 才接入主流程（settings / monitor / 前端）。
//! 接入完成后请移除此处的 `allow(dead_code)`。
#![allow(dead_code)]

pub mod http;
pub mod migrations;
pub mod provider;
pub mod provider_openrouter;
pub mod redact;
pub mod types;

#[cfg(test)]
pub mod testkit;
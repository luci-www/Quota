//! M1/M2：统一额度契约（Account / Provider / Snapshot / ErrorCode）、Provider 注册表、HTTP 与脱敏工具、
//! 额度历史 SQLite schema 的版本化迁移，以及移植自 QuotaPanel 的内置 provider。
//!
//! 状态：M2 接入主流程中（settings / monitor / 前端）。
#![allow(dead_code)]

pub mod browser;
pub mod commands;
pub mod history;
pub mod http;
pub mod i18n;
pub mod migrations;
pub mod provider;
pub mod provider_alibaba_coding;
pub mod provider_browser;
pub mod provider_chutes;
pub mod provider_clinepass;
pub mod provider_cn_browser;
pub mod provider_codebuff;
pub mod provider_commandcode;
pub mod provider_copilot;
pub mod provider_custom;
pub mod provider_devin;
pub mod provider_devpass;
pub mod provider_factory;
pub mod provider_grok;
pub mod provider_ibmbob;
pub mod provider_kimi;
pub mod provider_kimicode;
pub mod provider_minimax;
pub mod provider_openai_api;
pub mod provider_opencode;
pub mod provider_opendesign;
pub mod provider_openrouter;
pub mod provider_qwen_cloud;
pub mod provider_synthetic;
pub mod provider_volcengine;
pub mod provider_warp;
pub mod provider_zai;
pub mod redact;
pub mod runtime;
pub mod types;
pub mod util;
pub mod webhook;

#[cfg(test)]
pub mod testkit;

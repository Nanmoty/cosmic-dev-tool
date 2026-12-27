//! 金蝶云苍穹 Monitor Eye 日志查询集成。

// CosmicError 携带 details/hint 等上下文字段；错误在 CLI 边界统一透传，不为此拆分错误类型。
#![allow(clippy::result_large_err)]
#![deny(unsafe_op_in_unsafe_fn)]
#![deny(unused_must_use)]

pub mod analysis;
pub mod client;
pub mod crypto;
pub mod session;

pub use analysis::{AnalysisResult, analyze_logs, extract_trace_id};
pub use client::{
    DEFAULT_LOCAL_UTC_OFFSET_HOURS, DEFAULT_QUERY_HOURS, DEFAULT_QUERY_SIZE, LogQueryParams,
    LoginOptions, LoginOutcome, MonitorClient, QueryOutcome, SessionStatus, build_query_body,
    friendly_error_msg, resolve_time_window, validate_query_params,
};
pub use session::{MonitorSession, SessionLoad};

//! `agy-cortext`: Antigravity runtime for the dual-layer (Engram + Codex V2)
//! memory plugin. See the crate README / design doc for the architecture.

pub mod config;
pub mod consolidate;
pub mod control;
pub mod doctor;
pub mod engram;
pub mod external_sessions;
pub mod gateway;
pub mod hooks;
pub mod http_client;
pub mod mcp_ui;
pub mod periodic;
pub mod repo_id;
pub mod sessions;
pub mod state_db;
pub mod status;
pub mod transcript;
pub mod ui_backend;
pub mod updater;

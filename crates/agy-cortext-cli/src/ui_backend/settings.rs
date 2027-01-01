//! Settings, gateway model probing, and self-update handlers for the UI.

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::config::{ConfigData, ConfigState, Ctx, load_config_state, save_config_data};

use super::fresh_ctx_and_config;

pub fn check_update(
    ctx: &Ctx,
    channel: Option<&str>,
    include_engram: bool,
) -> Result<crate::updater::UpdateCheckResult> {
    crate::updater::check_updates(ctx, channel, include_engram)
}

pub fn apply_update(
    ctx: &Ctx,
    target: &str,
    channel: Option<&str>,
    force: bool,
) -> Result<crate::updater::UpdateApplyResult> {
    match target.trim().to_ascii_lowercase().as_str() {
        "engram" => crate::updater::apply_engram_update(ctx, force),
        "agy_cortext" | "agy-cortext" | "agy_memory" | "agy-memory" | "self" | "" => {
            crate::updater::apply_agy_cortext_update(ctx, channel, force)
        }
        other => bail!("unsupported update target: {other:?}"),
    }
}

pub fn get_config(ctx: &Ctx) -> ConfigState {
    load_config_state(&ctx.config_path())
}

pub fn fetch_gateway_models(
    ctx: &Ctx,
    gateway_url: Option<&str>,
    gateway_api_key_env: Option<&str>,
) -> crate::gateway::GatewayProbeResult {
    let (_, cfg_state) = fresh_ctx_and_config(ctx);
    let saved_url = Some(cfg_state.effective.phase1.gateway_url.trim()).filter(|s| !s.is_empty());
    let saved_key_env =
        Some(cfg_state.effective.phase1.gateway_api_key_env.trim()).filter(|s| !s.is_empty());
    let url = gateway_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(saved_url)
        .unwrap_or(&ctx.phase1.gateway_url);
    let key_env = gateway_api_key_env
        .map(str::trim)
        .filter(|s| !s.is_empty());
    crate::gateway::probe_gateway_authorized(url, key_env, saved_url, saved_key_env)
}

pub fn save_config(ctx: &Ctx, data: &ConfigData) -> Result<Value> {
    save_config_data(&ctx.memory_root, data)?;
    let state = load_config_state(&ctx.config_path());
    Ok(json!({
        "config": state.config,
        "effective": state.effective,
        "env_overrides": state.env_overrides,
        "config_path": state.config_path,
        "model_presets": state.model_presets,
        "saved": true,
    }))
}

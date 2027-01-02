//! Lightweight in-process periodic background sync scheduler hosted by `agy-cortext mcp-ui`.
//!
//! Zero extra OS daemons: runs only while Antigravity keeps the `agy-cortext-ui` MCP server
//! alive, wakes calmly via `Condvar::wait_timeout`, short-circuits strictly read-only when
//! disabled / outside the user's local time window / in native mode / in-flight / no pending
//! work, and claims a global SQLite `BEGIN IMMEDIATE` trigger slot across multiple Antigravity
//! windows before spawning detached `agy-cortext consolidate auto`.

use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use chrono::{Local, Timelike};
use serde::Serialize;

use crate::config::{
    BACKEND_GATEWAY, Ctx, IN_FLIGHT_RUN_WINDOW_MINUTES, is_minute_in_time_window,
};
use crate::hooks::{
    BACKLOG_WINDOW_DAYS, check_pending_engram, check_workspace_dirty_or_orphan,
    open_auto_consolidate_stderr,
};
use crate::sessions::{
    count_backlog_with_index, load_index_with_timeout, load_session_rows_with_timeout,
};
use crate::state_db::{StateDb, parse_utc_timestamp};
use crate::ui_backend::{ctx_with_fresh_config, resolve_trigger_cwd};

const STARTUP_GRACE_SECS: u64 = 15;
const MAX_POLL_SECS: u64 = 60;
const PERIODIC_DB_TIMEOUT_MS: u64 = 500;
const PERIODIC_INDEX_RETRY_DELAYS_MS: &[u64] = &[50];

/// Read-only snapshot of periodic sync configuration & live window status for the UI / CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PeriodicSyncStatus {
    pub enabled: bool,
    pub interval_minutes: u64,
    pub window_enabled: bool,
    pub window_start: String,
    pub window_end: String,
    pub in_window_now: bool,
    /// `"gateway_auto"` | `"native_automation_hint"` | `"disabled"`
    pub mode: String,
    pub last_periodic_trigger_at: Option<String>,
}

/// Deterministic outcome of a single periodic scheduler tick (unit-testable without spawning).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeriodicTickOutcome {
    Disabled,
    OutsideWindow,
    NativeModeOnly,
    GatewayNotConfigured,
    InFlight,
    IntervalNotElapsed,
    NoPendingWork,
    ClaimContended,
    Triggered,
}

fn current_local_hm() -> (u32, u32) {
    let local = Local::now();
    (local.hour(), local.minute())
}

/// Compute a strictly read-only status snapshot of periodic sync using current local wall-clock time.
pub fn periodic_sync_status(ctx: &Ctx) -> PeriodicSyncStatus {
    periodic_sync_status_at(ctx, current_local_hm())
}

/// Deterministic variant of [`periodic_sync_status`] taking an explicit local `(hour, minute)`.
pub fn periodic_sync_status_at(ctx: &Ctx, local_hm: (u32, u32)) -> PeriodicSyncStatus {
    let fresh = ctx_with_fresh_config(ctx);
    let ac = &fresh.auto_consolidate;
    let enabled = ac.enabled && ac.periodic_interval_minutes > 0;
    let in_window_now = if ac.periodic_window_enabled {
        is_minute_in_time_window(
            local_hm.0,
            local_hm.1,
            &ac.periodic_window_start,
            &ac.periodic_window_end,
        )
    } else {
        true
    };
    let mode = if !enabled {
        "disabled"
    } else if fresh.phase1.backend == BACKEND_GATEWAY {
        "gateway_auto"
    } else {
        "native_automation_hint"
    };
    let last_periodic_trigger_at = StateDb::open_readonly_with_timeout(
        &fresh.state_db_path(),
        Duration::from_millis(PERIODIC_DB_TIMEOUT_MS),
    )
    .ok()
    .flatten()
    .and_then(|db| db.get_meta(StateDb::PERIODIC_TRIGGER_META_KEY).ok().flatten());

    PeriodicSyncStatus {
        enabled,
        interval_minutes: ac.periodic_interval_minutes,
        window_enabled: ac.periodic_window_enabled,
        window_start: ac.periodic_window_start.clone(),
        window_end: ac.periodic_window_end.clone(),
        in_window_now,
        mode: mode.to_string(),
        last_periodic_trigger_at,
    }
}

/// Evaluate one periodic sync tick using an explicit local `(hour, minute)` and spawner hook.
/// Strictly read-only unless all gates pass and pending work is present.
pub fn evaluate_and_run_periodic_tick_with<F>(
    ctx: &Ctx,
    local_hm: (u32, u32),
    spawn_fn: F,
) -> PeriodicTickOutcome
where
    F: FnOnce(&Ctx),
{
    let fresh = ctx_with_fresh_config(ctx);
    let ac = &fresh.auto_consolidate;
    if !ac.enabled || ac.periodic_interval_minutes == 0 {
        return PeriodicTickOutcome::Disabled;
    }
    if ac.periodic_window_enabled
        && !is_minute_in_time_window(
            local_hm.0,
            local_hm.1,
            &ac.periodic_window_start,
            &ac.periodic_window_end,
        )
    {
        return PeriodicTickOutcome::OutsideWindow;
    }
    if fresh.phase1.backend != BACKEND_GATEWAY {
        return PeriodicTickOutcome::NativeModeOnly;
    }
    if fresh.phase1.gateway_url.trim().is_empty() || fresh.phase1.gateway_model.trim().is_empty() {
        return PeriodicTickOutcome::GatewayNotConfigured;
    }

    let now = fresh.current_time();
    let interval = chrono::Duration::minutes(ac.periodic_interval_minutes as i64);
    let lease_window = chrono::Duration::minutes(IN_FLIGHT_RUN_WINDOW_MINUTES);

    let db_opt = match StateDb::open_readonly_with_timeout(
        &fresh.state_db_path(),
        Duration::from_millis(PERIODIC_DB_TIMEOUT_MS),
    ) {
        Ok(opt) => opt,
        Err(err) => {
            eprintln!("agy-cortext periodic: cannot open state.db read-only: {err:#}");
            None
        }
    };
    if let Some(db) = db_opt.as_ref() {
        if db.has_active_workspace_lease(now, lease_window).unwrap_or(false) {
            return PeriodicTickOutcome::InFlight;
        }
        let periodic_ts = db.get_meta(StateDb::PERIODIC_TRIGGER_META_KEY).ok().flatten();
        let auto_ts = db.get_meta(&StateDb::auto_trigger_meta_key(None)).ok().flatten();
        let last_finished_ts = db.last_finished_run(None).ok().flatten().and_then(|r| r.finished_at);
        let most_recent = [periodic_ts, auto_ts, last_finished_ts]
            .into_iter()
            .flatten()
            .filter_map(|s| parse_utc_timestamp(&s))
            .max();
        if let Some(last) = most_recent
            && now.signed_duration_since(last) < interval
        {
            return PeriodicTickOutcome::IntervalNotElapsed;
        }
    }

    let rows = load_session_rows_with_timeout(&fresh, Duration::from_millis(PERIODIC_DB_TIMEOUT_MS));
    let index = load_index_with_timeout(
        &fresh,
        PERIODIC_DB_TIMEOUT_MS,
        PERIODIC_INDEX_RETRY_DELAYS_MS,
    );
    let backlog = count_backlog_with_index(&fresh, &rows, &index, None, None, BACKLOG_WINDOW_DAYS);
    let has_dirty_or_orphan =
        check_workspace_dirty_or_orphan(&fresh, None, db_opt.as_ref()).is_some();
    let has_pending_engram = check_pending_engram(&fresh, None, None, db_opt.as_ref()).is_some();
    if backlog == 0 && !has_dirty_or_orphan && !has_pending_engram {
        return PeriodicTickOutcome::NoPendingWork;
    }

    // Release read-only handle before acquiring the short write claim.
    drop(db_opt);
    let claimed = match StateDb::open_with_timeout(
        &fresh.state_db_path(),
        Duration::from_millis(PERIODIC_DB_TIMEOUT_MS * 2),
    ) {
        Ok(db) => match db.try_claim_periodic_trigger(now, interval, lease_window) {
            Ok(won) => won,
            Err(err) => {
                eprintln!("agy-cortext periodic: failed to claim periodic trigger: {err:#}");
                return PeriodicTickOutcome::ClaimContended;
            }
        },
        Err(err) => {
            eprintln!("agy-cortext periodic: failed to open state.db for claim: {err:#}");
            return PeriodicTickOutcome::ClaimContended;
        }
    };
    if !claimed {
        return PeriodicTickOutcome::ClaimContended;
    }

    spawn_fn(&fresh);
    PeriodicTickOutcome::Triggered
}

fn spawn_periodic_consolidate_auto(ctx: &Ctx) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let cwd = resolve_trigger_cwd(ctx, None);
    let mut cmd = Command::new(exe);
    crate::config::apply_detached_spawn_flags(&mut cmd);
    cmd.args(["consolidate", "auto"])
        .arg(format!("--cwd={}", cwd.display()));
    let stderr = open_auto_consolidate_stderr(&ctx.memory_root);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr);
    match cmd.spawn() {
        Ok(mut child) => {
            let pid = child.id();
            // Reap detached child on a lightweight thread so long-lived `mcp-ui` leaves no zombies.
            let _ = thread::Builder::new()
                .name(format!("reap-periodic-{pid}"))
                .spawn(move || {
                    let _ = child.wait();
                });
        }
        Err(err) => {
            eprintln!("agy-cortext periodic: failed to spawn consolidate auto: {err}");
        }
    }
}

#[derive(Default)]
struct SchedulerSignal {
    stop: bool,
    wake_generation: u64,
}

/// Handle managing the lifetime of the in-process periodic sync worker thread.
pub struct PeriodicSchedulerHandle {
    signal: Arc<(Mutex<SchedulerSignal>, Condvar)>,
    join: Option<JoinHandle<()>>,
}

impl PeriodicSchedulerHandle {
    /// Spawn the background periodic sync loop. Always stops cleanly on [`stop`](Self::stop) or `Drop`.
    pub fn start(ctx: &Ctx) -> Self {
        let signal = Arc::new((Mutex::new(SchedulerSignal::default()), Condvar::new()));
        let worker_signal = Arc::clone(&signal);
        let worker_ctx = ctx.clone();

        let join = thread::Builder::new()
            .name("agy-cortext-periodic-sync".to_string())
            .spawn(move || {
                scheduler_loop(
                    worker_ctx,
                    worker_signal,
                    Duration::from_secs(STARTUP_GRACE_SECS),
                    Duration::from_secs(MAX_POLL_SECS),
                );
            })
            .ok();

        Self { signal, join }
    }

    /// Wake the scheduler immediately after `ui_save_config` updates `config.json`.
    pub fn notify_config_changed(&self) {
        let (lock, cvar) = &*self.signal;
        let mut sig = lock.lock().unwrap_or_else(|e| e.into_inner());
        sig.wake_generation = sig.wake_generation.wrapping_add(1);
        cvar.notify_all();
    }

    /// Stop the worker thread and wait for it to exit cleanly.
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        {
            let (lock, cvar) = &*self.signal;
            let mut sig = lock.lock().unwrap_or_else(|e| e.into_inner());
            sig.stop = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PeriodicSchedulerHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn wait_for_next_tick(
    signal: &(Mutex<SchedulerSignal>, Condvar),
    duration: Duration,
    last_gen: &mut u64,
) -> bool {
    let (lock, cvar) = signal;
    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if guard.stop {
        return false;
    }
    if guard.wake_generation != *last_gen {
        *last_gen = guard.wake_generation;
        return true;
    }
    let (guard, _) = cvar
        .wait_timeout(guard, duration)
        .unwrap_or_else(|e| e.into_inner());
    if guard.stop {
        return false;
    }
    *last_gen = guard.wake_generation;
    true
}

fn scheduler_loop(
    ctx: Ctx,
    signal: Arc<(Mutex<SchedulerSignal>, Condvar)>,
    startup_grace: Duration,
    max_poll: Duration,
) {
    let mut last_gen = 0u64;
    if !wait_for_next_tick(&signal, startup_grace, &mut last_gen) {
        return;
    }
    loop {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = evaluate_and_run_periodic_tick_with(
                &ctx,
                current_local_hm(),
                spawn_periodic_consolidate_auto,
            );
        }));
        let fresh = ctx_with_fresh_config(&ctx);
        let sleep_dur = if fresh.auto_consolidate.enabled
            && fresh.auto_consolidate.periodic_interval_minutes > 0
            && fresh.phase1.backend == BACKEND_GATEWAY
        {
            Duration::from_secs(
                fresh
                    .auto_consolidate
                    .periodic_interval_minutes
                    .saturating_mul(60),
            )
            .min(max_poll)
        } else {
            max_poll
        };
        if !wait_for_next_tick(&signal, sleep_dur, &mut last_gen) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tempfile::TempDir;

    use crate::config::{ConfigData, save_config_data};
    use crate::state_db::now_rfc3339;

    use super::*;

    fn test_gateway_ctx(tmp: &TempDir) -> Ctx {
        let mut ctx = Ctx::for_home(tmp.path());
        let mut cfg = ConfigData::default();
        cfg.phase1.backend = BACKEND_GATEWAY.to_string();
        cfg.phase1.gateway_url = "http://127.0.0.1:8241".to_string();
        cfg.phase1.gateway_model = "demo-model".to_string();
        cfg.auto_consolidate.enabled = true;
        cfg.auto_consolidate.min_sessions = 5;
        cfg.auto_consolidate.min_idle_minutes = 10;
        cfg.auto_consolidate.periodic_interval_minutes = 30;
        cfg.auto_consolidate.periodic_window_enabled = false;
        save_config_data(&ctx.memory_root, &cfg).unwrap();
        ctx.phase1 = cfg.phase1;
        ctx.auto_consolidate.periodic_interval_minutes = 30;
        ctx
    }

    fn seed_one_idle_session(ctx: &Ctx) {
        let app_dir = ctx.brain_dirs[0].parent().unwrap();
        fs::create_dir_all(app_dir).unwrap();
        let conn = rusqlite::Connection::open(app_dir.join("conversation_summaries.db")).unwrap();
        conn.execute(
            "CREATE TABLE IF NOT EXISTS conversation_summaries (
                id TEXT PRIMARY KEY,
                title TEXT,
                workspace_uris TEXT,
                parent_conversation_id TEXT,
                status TEXT,
                not_fully_idle INTEGER
            )",
            [],
        )
        .unwrap();
        let log_dir = ctx.brain_dirs[0].join("sess-periodic-1/.system_generated/logs");
        fs::create_dir_all(&log_dir).unwrap();
        fs::write(
            log_dir.join("transcript.jsonl"),
            "{\"type\":\"USER_INPUT\",\"content\":\"remember this architectural decision\"}\n",
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO conversation_summaries VALUES ('sess-periodic-1', 'Periodic Test', '[\"file:///demo/repo\"]', '', 'IDLE', 0)",
            [],
        )
        .unwrap();
    }

    #[test]
    fn periodic_tick_respects_disabled_native_window_and_no_pending_work() {
        let tmp = TempDir::new().unwrap();
        let mut ctx = test_gateway_ctx(&tmp);
        ctx.now += chrono::Duration::minutes(20);

        // 1) Disabled when periodic_interval_minutes == 0.
        let mut cfg = crate::config::load_config_state_with_env(&ctx.config_path(), |_| None).config;
        cfg.auto_consolidate.periodic_interval_minutes = 0;
        save_config_data(&ctx.memory_root, &cfg).unwrap();
        assert_eq!(
            evaluate_and_run_periodic_tick_with(&ctx, (10, 0), |_| panic!("must not spawn")),
            PeriodicTickOutcome::Disabled
        );

        // 2) Enabled with same-day window [09:00, 23:00): outside at 08:59 & 23:00, inside at 09:00.
        cfg.auto_consolidate.periodic_interval_minutes = 30;
        cfg.auto_consolidate.periodic_window_enabled = true;
        cfg.auto_consolidate.periodic_window_start = "09:00".into();
        cfg.auto_consolidate.periodic_window_end = "23:00".into();
        save_config_data(&ctx.memory_root, &cfg).unwrap();
        assert_eq!(
            evaluate_and_run_periodic_tick_with(&ctx, (8, 59), |_| panic!("must not spawn")),
            PeriodicTickOutcome::OutsideWindow
        );
        assert_eq!(
            evaluate_and_run_periodic_tick_with(&ctx, (23, 0), |_| panic!("must not spawn")),
            PeriodicTickOutcome::OutsideWindow
        );
        // Inside window but no pending sessions/notes/engram -> NoPendingWork without creating state.db.
        assert_eq!(
            evaluate_and_run_periodic_tick_with(&ctx, (9, 0), |_| panic!("must not spawn")),
            PeriodicTickOutcome::NoPendingWork
        );
        assert!(!ctx.state_db_path().exists(), "NoPendingWork must not create state.db");

        // 3) Cross-midnight window [22:00, 06:00): active at 23:30 & 02:15, inactive at 12:00.
        cfg.auto_consolidate.periodic_window_start = "22:00".into();
        cfg.auto_consolidate.periodic_window_end = "06:00".into();
        save_config_data(&ctx.memory_root, &cfg).unwrap();
        assert_eq!(
            evaluate_and_run_periodic_tick_with(&ctx, (12, 0), |_| panic!("must not spawn")),
            PeriodicTickOutcome::OutsideWindow
        );
        assert_eq!(
            evaluate_and_run_periodic_tick_with(&ctx, (23, 30), |_| panic!("must not spawn")),
            PeriodicTickOutcome::NoPendingWork
        );
        assert_eq!(
            evaluate_and_run_periodic_tick_with(&ctx, (2, 15), |_| panic!("must not spawn")),
            PeriodicTickOutcome::NoPendingWork
        );

        // 4) Native mode returns NativeModeOnly (never spawns headless gateway runner).
        cfg.phase1.backend = crate::config::BACKEND_NATIVE.to_string();
        cfg.auto_consolidate.periodic_window_enabled = false;
        save_config_data(&ctx.memory_root, &cfg).unwrap();
        assert_eq!(
            evaluate_and_run_periodic_tick_with(&ctx, (10, 0), |_| panic!("must not spawn")),
            PeriodicTickOutcome::NativeModeOnly
        );
        let st = periodic_sync_status_at(&ctx, (10, 0));
        assert!(st.enabled);
        assert_eq!(st.mode, "native_automation_hint");
    }

    #[test]
    fn periodic_tick_triggers_on_single_idle_session_dedups_and_respects_active_lease() {
        let tmp = TempDir::new().unwrap();
        let mut ctx = test_gateway_ctx(&tmp);
        seed_one_idle_session(&ctx);
        // Advance clock 20 minutes past session file mtime so it clears default 10m min_idle.
        ctx.now += chrono::Duration::minutes(20);

        let spawns = AtomicUsize::new(0);
        // Even with only 1 session (< min_sessions=5), explicit periodic sync triggers!
        let outcome1 = evaluate_and_run_periodic_tick_with(&ctx, (10, 0), |_| {
            spawns.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(outcome1, PeriodicTickOutcome::Triggered);
        assert_eq!(spawns.load(Ordering::SeqCst), 1);

        // Immediate second tick (e.g. second Antigravity window) within 30m interval is deduplicated.
        let outcome2 = evaluate_and_run_periodic_tick_with(&ctx, (10, 5), |_| {
            spawns.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(outcome2, PeriodicTickOutcome::IntervalNotElapsed);
        assert_eq!(spawns.load(Ordering::SeqCst), 1);

        // Advance past 30m interval, but with an active consolidation lease -> InFlight blocks trigger.
        ctx.now += chrono::Duration::minutes(31);
        let db = StateDb::open(&ctx.state_db_path()).unwrap();
        let exp = now_rfc3339(ctx.now + chrono::Duration::minutes(20));
        db.start_run_with_lease("r-busy", "repo-a", Path::new("/tmp/s"), "tok", &exp, ctx.now)
            .unwrap();
        drop(db);
        let outcome3 = evaluate_and_run_periodic_tick_with(&ctx, (10, 36), |_| {
            spawns.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(outcome3, PeriodicTickOutcome::InFlight);
        assert_eq!(spawns.load(Ordering::SeqCst), 1);

        // Finish run and advance another 31m -> triggers again cleanly.
        let db = StateDb::open(&ctx.state_db_path()).unwrap();
        db.finish_run("r-busy", "repo-a", 0, 0, None, None, None, ctx.now).unwrap();
        drop(db);
        ctx.now += chrono::Duration::minutes(31);
        let outcome4 = evaluate_and_run_periodic_tick_with(&ctx, (11, 7), |_| {
            spawns.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(outcome4, PeriodicTickOutcome::Triggered);
        assert_eq!(spawns.load(Ordering::SeqCst), 2);

        let st = periodic_sync_status_at(&ctx, (11, 7));
        assert_eq!(st.mode, "gateway_auto");
        assert!(st.last_periodic_trigger_at.is_some());
    }

    #[test]
    fn periodic_scheduler_handle_wakes_and_stops_cleanly() {
        let tmp = TempDir::new().unwrap();
        let ctx = Ctx::for_home(tmp.path());
        let handle = PeriodicSchedulerHandle::start(&ctx);
        handle.notify_config_changed();
        handle.stop();
    }
}

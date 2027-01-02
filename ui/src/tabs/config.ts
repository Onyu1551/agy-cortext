import {
  DEFAULT_CONFIG,
  DEFAULT_EXTERNAL_SOURCES,
  type ConfigData,
  type ConfigResponse,
  type EnvOverrideInfo,
  type ExternalSourcesConfigData,
  type GatewayModelInfo,
  type GatewayProbeResult,
  type Phase1Backend,
  type Phase1GatewayProtocol,
  type Phase2ReasoningEffort,
  type UpdateChannel,
  type UpdateCheckResult,
} from '../types';
import { escapeHtml, formatLocalTime, ICONS } from '../utils';

export interface ConfigTabCallbacks {
  onSave: (config: ConfigData) => Promise<void>;
  onFetchGatewayModels: (
    gatewayUrl: string,
    gatewayApiKeyEnv: string,
    saveBeforeProbe?: ConfigData,
  ) => Promise<void>;
  onClearGatewayProbe?: () => void;
  onCheckUpdate: (channel: UpdateChannel) => Promise<void>;
  onApplyUpdate: (target: 'agy_cortext' | 'engram', channel: UpdateChannel) => Promise<void>;
  onRestartServer: () => Promise<void>;
  onResetDefaults?: () => void;
}

export interface ConfigViewModel {
  data: ConfigResponse | null;
  loading: boolean;
  saving: boolean;
  error: string | null;
  gatewayProbe: GatewayProbeResult | null;
  fetchingGatewayModels: boolean;
  updateCheck: UpdateCheckResult | null;
  updateFeedback: { ok: boolean; target: 'agy_cortext' | 'engram'; message: string } | null;
  checkingUpdate: boolean;
  updatingTarget: 'agy_cortext' | 'engram' | null;
  restarting: boolean;
}

const CUSTOM_SENTINEL = '__custom__';
const ENV_VAR_RE = /^[A-Za-z_][A-Za-z0-9_]*$/;
const HHMM_RE = /^([01]\d|2[0-3]):[0-5]\d$/;

const PERIODIC_INTERVAL_PRESETS = [15, 30, 60, 120, 240] as const;
const PERIODIC_WINDOW_PRESETS: ReadonlyArray<{ label: string; start: string; end: string }> = [
  { label: '白天 09:00–23:00', start: '09:00', end: '23:00' },
  { label: '工作 09:00–18:00', start: '09:00', end: '18:00' },
  { label: '夜间 22:00–06:00', start: '22:00', end: '06:00' },
];

function formatIntervalLabel(minutes: number): string {
  if (minutes <= 0) return '已关闭';
  if (minutes % 60 === 0 && minutes >= 60) {
    return `${minutes / 60} 小时`;
  }
  return `${minutes} 分钟`;
}

function buildNativeAutomationPrompt(
  intervalMinutes: number,
  windowEnabled: boolean,
  windowStart: string,
  windowEnd: string,
): string {
  const cadence = formatIntervalLabel(intervalMinutes);
  const windowClause = windowEnabled
    ? `，仅在每天本机时间 ${windowStart}–${windowEnd} 之间运行`
    : '（全天候）';
  return `请使用 /automation 为我创建一个后台定时任务：每隔 ${cadence}${windowClause} 自动运行 /cortext-consolidate，把近期闲置的对话整理进 agy-cortext 双层手册；若没有新增未整理会话则直接结束。`;
}

function normalizeExternalSources(src?: ExternalSourcesConfigData): ExternalSourcesConfigData {
  return {
    claude_code: {
      enabled: Boolean(src?.claude_code?.enabled ?? DEFAULT_EXTERNAL_SOURCES.claude_code.enabled),
      roots: [...(src?.claude_code?.roots ?? [])],
    },
    dsh: {
      enabled: Boolean(src?.dsh?.enabled ?? DEFAULT_EXTERNAL_SOURCES.dsh.enabled),
      roots: [...(src?.dsh?.roots ?? [])],
    },
    codex: {
      enabled: Boolean(src?.codex?.enabled ?? DEFAULT_EXTERNAL_SOURCES.codex.enabled),
      roots: [...(src?.codex?.roots ?? [])],
      include_archived: Boolean(
        src?.codex?.include_archived ?? DEFAULT_EXTERNAL_SOURCES.codex.include_archived,
      ),
    },
  };
}

function parseRootsInput(raw: string): string[] {
  return raw
    .split(/[\n,]/)
    .map((s) => s.trim())
    .filter((s) => s.length > 0);
}

function rootsEqual(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((v, i) => v === b[i]);
}

function cloneConfig(c: ConfigData): ConfigData {
  return {
    auto_consolidate: {
      ...DEFAULT_CONFIG.auto_consolidate,
      ...c.auto_consolidate,
      min_idle_minutes:
        c.auto_consolidate.min_idle_minutes ?? DEFAULT_CONFIG.auto_consolidate.min_idle_minutes ?? 10,
      max_fail_count:
        c.auto_consolidate.max_fail_count ?? DEFAULT_CONFIG.auto_consolidate.max_fail_count ?? 3,
      periodic_interval_minutes:
        c.auto_consolidate.periodic_interval_minutes ??
        DEFAULT_CONFIG.auto_consolidate.periodic_interval_minutes ??
        0,
      periodic_window_enabled: Boolean(
        c.auto_consolidate.periodic_window_enabled ??
          DEFAULT_CONFIG.auto_consolidate.periodic_window_enabled ??
          false,
      ),
      periodic_window_start:
        c.auto_consolidate.periodic_window_start ??
        DEFAULT_CONFIG.auto_consolidate.periodic_window_start ??
        '09:00',
      periodic_window_end:
        c.auto_consolidate.periodic_window_end ??
        DEFAULT_CONFIG.auto_consolidate.periodic_window_end ??
        '23:00',
    },
    manual_consolidate: { ...c.manual_consolidate },
    phase1: { ...DEFAULT_CONFIG.phase1, ...(c.phase1 ?? {}) },
    phase2: {
      ...DEFAULT_CONFIG.phase2,
      ...(c.phase2 ?? {}),
      gateway_protocol: c.phase2?.gateway_protocol ?? '',
    },
    update: { ...(c.update ?? DEFAULT_CONFIG.update) },
    external_sources: normalizeExternalSources(c.external_sources),
  };
}

function configsEqual(a: ConfigData, b: ConfigData): boolean {
  const ap = { ...DEFAULT_CONFIG.phase1, ...(a.phase1 ?? {}) };
  const bp = { ...DEFAULT_CONFIG.phase1, ...(b.phase1 ?? {}) };
  const ap2 = { ...DEFAULT_CONFIG.phase2, ...(a.phase2 ?? {}) };
  const bp2 = { ...DEFAULT_CONFIG.phase2, ...(b.phase2 ?? {}) };
  const au = a.update ?? DEFAULT_CONFIG.update;
  const bu = b.update ?? DEFAULT_CONFIG.update;
  const aa = { ...DEFAULT_CONFIG.auto_consolidate, ...a.auto_consolidate };
  const ba = { ...DEFAULT_CONFIG.auto_consolidate, ...b.auto_consolidate };
  const ae = normalizeExternalSources(a.external_sources);
  const be = normalizeExternalSources(b.external_sources);
  return (
    aa.enabled === ba.enabled &&
    aa.model === ba.model &&
    aa.min_sessions === ba.min_sessions &&
    aa.max_hours === ba.max_hours &&
    aa.cooldown_minutes === ba.cooldown_minutes &&
    (aa.min_idle_minutes ?? 10) === (ba.min_idle_minutes ?? 10) &&
    (aa.max_fail_count ?? 3) === (ba.max_fail_count ?? 3) &&
    (aa.periodic_interval_minutes ?? 0) === (ba.periodic_interval_minutes ?? 0) &&
    Boolean(aa.periodic_window_enabled ?? false) === Boolean(ba.periodic_window_enabled ?? false) &&
    (aa.periodic_window_start ?? '09:00') === (ba.periodic_window_start ?? '09:00') &&
    (aa.periodic_window_end ?? '23:00') === (ba.periodic_window_end ?? '23:00') &&
    a.manual_consolidate.model === b.manual_consolidate.model &&
    ap.backend === bp.backend &&
    ap.native_model === bp.native_model &&
    ap.gateway_url === bp.gateway_url &&
    ap.gateway_model === bp.gateway_model &&
    ap.gateway_protocol === bp.gateway_protocol &&
    ap.gateway_api_key_env === bp.gateway_api_key_env &&
    ap.disable_thinking === bp.disable_thinking &&
    ap.concurrency === bp.concurrency &&
    ap.fallback_to_native === bp.fallback_to_native &&
    ap2.gateway_model === bp2.gateway_model &&
    (ap2.gateway_protocol ?? '') === (bp2.gateway_protocol ?? '') &&
    ap2.disable_thinking === bp2.disable_thinking &&
    ap2.reasoning_effort === bp2.reasoning_effort &&
    au.auto_enabled === bu.auto_enabled &&
    au.channel === bu.channel &&
    au.check_interval_hours === bu.check_interval_hours &&
    ae.claude_code.enabled === be.claude_code.enabled &&
    rootsEqual(ae.claude_code.roots, be.claude_code.roots) &&
    ae.dsh.enabled === be.dsh.enabled &&
    rootsEqual(ae.dsh.roots, be.dsh.roots) &&
    ae.codex.enabled === be.codex.enabled &&
    ae.codex.include_archived === be.codex.include_archived &&
    rootsEqual(ae.codex.roots, be.codex.roots)
  );
}

function formatGatewayModelLabel(m: GatewayModelInfo): string {
  const name = m.display_name && m.display_name !== m.id ? `${m.display_name} [${m.id}]` : m.id;
  const meta: string[] = [];
  if (m.ratio) meta.push(m.ratio);
  if (m.context_window) meta.push(`${Math.round(m.context_window / 1000)}k ctx`);
  meta.push(m.suggested_protocol);
  return `${name} (${meta.join(', ')})`;
}

function findOverride(
  overrides: Record<string, EnvOverrideInfo>,
  dotKey: string,
  envVarName: string,
): EnvOverrideInfo | null {
  if (overrides[dotKey]) return overrides[dotKey];
  for (const val of Object.values(overrides)) {
    if (val && val.env_var === envVarName) return val;
  }
  return null;
}

export class ConfigTabView {
  private container: HTMLElement | null = null;
  private callbacks: ConfigTabCallbacks;
  private draft: ConfigData = cloneConfig(DEFAULT_CONFIG);
  private draftAutoCustom = false;
  private draftManualCustom = false;
  private draftPhase1NativeCustom = false;
  private draftGatewayModelCustom = false;
  private draftPhase2GwModelCustom = false;
  private phase2ProtoExplicit = false;
  private initializedFromServer = false;
  private activeNavKey: 'p1' | 'auto' | 'p2' | 'external' | 'update' = 'p1';
  private lastVm: ConfigViewModel | null = null;
  private validationError: string | null = null;
  private lastNonZeroPeriodicMinutes = 60;
  private automationCopied = false;

  constructor(callbacks: ConfigTabCallbacks) {
    this.callbacks = callbacks;
  }

  resetFromServer(res: ConfigResponse): void {
    this.draft = cloneConfig(res.config);
    const presets = res.model_presets ?? [];
    this.draftAutoCustom = !presets.includes(this.draft.auto_consolidate.model);
    this.draftManualCustom = !presets.includes(this.draft.manual_consolidate.model);
    this.draftPhase1NativeCustom = !presets.includes(this.draft.phase1.native_model);
    this.draftGatewayModelCustom = false;
    this.draftPhase2GwModelCustom = false;
    this.phase2ProtoExplicit = Boolean((this.draft.phase2.gateway_protocol ?? '').trim());
    const pMin = this.draft.auto_consolidate.periodic_interval_minutes ?? 0;
    if (pMin > 0) {
      this.lastNonZeroPeriodicMinutes = pMin;
    }
    this.automationCopied = false;
    this.initializedFromServer = true;
    this.validationError = null;
  }

  mount(container: HTMLElement, vm: ConfigViewModel): void {
    this.container = container;
    this.update(vm);
  }

  update(vm: ConfigViewModel): void {
    this.lastVm = vm;
    if (vm.data && !this.initializedFromServer) {
      this.resetFromServer(vm.data);
    }
    this.render();
  }

  private render(): void {
    if (!this.container || !this.lastVm) return;
    const vm = this.lastVm;

    if (vm.error) {
      this.container.innerHTML = `
        <div class="banner banner-danger">${ICONS.warning}<span>${escapeHtml(vm.error)}</span></div>
      `;
      return;
    }

    if (vm.loading && !vm.data) {
      this.container.innerHTML = `
        <div class="ledger-panel"><div class="empty-state"><div class="empty-title">正在读取配置…</div></div></div>
      `;
      return;
    }

    const data = vm.data;
    if (!data) return;

    const presets = data.model_presets ?? [];
    const overrides = data.env_overrides ?? {};
    const overrideCount = Object.keys(overrides).length;
    const dirty = !configsEqual(this.draft, data.config);

    const ovEnabled = findOverride(overrides, 'auto_consolidate.enabled', 'AGY_CORTEXT_AUTO_CONSOLIDATE');
    const ovAutoModel = findOverride(overrides, 'auto_consolidate.model', 'AGY_CORTEXT_AUTO_MODEL');
    const ovMinSessions = findOverride(
      overrides,
      'auto_consolidate.min_sessions',
      'AGY_CORTEXT_AUTO_CONSOLIDATE_MIN_SESSIONS',
    );
    const ovMaxHours = findOverride(
      overrides,
      'auto_consolidate.max_hours',
      'AGY_CORTEXT_AUTO_CONSOLIDATE_MAX_HOURS',
    );
    const ovCooldown = findOverride(
      overrides,
      'auto_consolidate.cooldown_minutes',
      'AGY_CORTEXT_AUTO_CONSOLIDATE_COOLDOWN_MINUTES',
    );
    const ovMinIdle = findOverride(
      overrides,
      'auto_consolidate.min_idle_minutes',
      'AGY_CORTEXT_MIN_IDLE_MINUTES',
    );
    const ovMaxFail = findOverride(
      overrides,
      'auto_consolidate.max_fail_count',
      'AGY_CORTEXT_MAX_FAIL_COUNT',
    );
    const ovPeriodicInterval = findOverride(
      overrides,
      'auto_consolidate.periodic_interval_minutes',
      'AGY_CORTEXT_PERIODIC_INTERVAL_MINUTES',
    );
    const ovPeriodicWindowEnabled = findOverride(
      overrides,
      'auto_consolidate.periodic_window_enabled',
      'AGY_CORTEXT_PERIODIC_WINDOW_ENABLED',
    );
    const ovPeriodicWindowStart = findOverride(
      overrides,
      'auto_consolidate.periodic_window_start',
      'AGY_CORTEXT_PERIODIC_WINDOW_START',
    );
    const ovPeriodicWindowEnd = findOverride(
      overrides,
      'auto_consolidate.periodic_window_end',
      'AGY_CORTEXT_PERIODIC_WINDOW_END',
    );
    const ovManualModel = findOverride(overrides, 'manual_consolidate.model', 'AGY_CORTEXT_MANUAL_MODEL');
    const ovP2GwModel = findOverride(overrides, 'phase2.gateway_model', 'AGY_CORTEXT_PHASE2_GATEWAY_MODEL');
    const ovP2GwProto = findOverride(overrides, 'phase2.gateway_protocol', 'AGY_CORTEXT_PHASE2_GATEWAY_PROTOCOL');
    const ovP2NoThink = findOverride(overrides, 'phase2.disable_thinking', 'AGY_CORTEXT_PHASE2_DISABLE_THINKING');
    const ovP2Effort = findOverride(overrides, 'phase2.reasoning_effort', 'AGY_CORTEXT_PHASE2_REASONING_EFFORT');
    const ovP1Backend = findOverride(overrides, 'phase1.backend', 'AGY_CORTEXT_PHASE1_BACKEND');
    const ovP1NativeModel = findOverride(overrides, 'phase1.native_model', 'AGY_CORTEXT_PHASE1_MODEL');
    const ovP1GwUrl = findOverride(overrides, 'phase1.gateway_url', 'AGY_CORTEXT_PHASE1_GATEWAY_URL');
    const ovP1GwModel = findOverride(overrides, 'phase1.gateway_model', 'AGY_CORTEXT_PHASE1_GATEWAY_MODEL');
    const ovP1GwProto = findOverride(overrides, 'phase1.gateway_protocol', 'AGY_CORTEXT_PHASE1_GATEWAY_PROTOCOL');
    const ovP1GwKeyEnv = findOverride(overrides, 'phase1.gateway_api_key_env', 'AGY_CORTEXT_PHASE1_GATEWAY_API_KEY_ENV');
    const ovP1Concurrency = findOverride(overrides, 'phase1.concurrency', 'AGY_CORTEXT_PHASE1_CONCURRENCY');
    const ovUpdateEnabled = findOverride(overrides, 'update.auto_enabled', 'AGY_CORTEXT_AUTO_UPDATE');
    const ovUpdateChannel = findOverride(overrides, 'update.channel', 'AGY_CORTEXT_UPDATE_CHANNEL');
    const ovExtClaude = findOverride(
      overrides,
      'external_sources.claude_code.enabled',
      'AGY_CORTEXT_EXTERNAL_CLAUDE_ENABLED',
    );
    const ovExtDsh = findOverride(
      overrides,
      'external_sources.dsh.enabled',
      'AGY_CORTEXT_EXTERNAL_DSH_ENABLED',
    );
    const ovExtCodex = findOverride(
      overrides,
      'external_sources.codex.enabled',
      'AGY_CORTEXT_EXTERNAL_CODEX_ENABLED',
    );
    const ovExtCodexArchived = findOverride(
      overrides,
      'external_sources.codex.include_archived',
      'AGY_CORTEXT_EXTERNAL_CODEX_INCLUDE_ARCHIVED',
    );
    const extCfg = normalizeExternalSources(this.draft.external_sources);
    const extEnabledCount =
      (extCfg.claude_code.enabled ? 1 : 0) +
      (extCfg.dsh.enabled ? 1 : 0) +
      (extCfg.codex.enabled ? 1 : 0);

    const gwProbe = vm.gatewayProbe;
    const gwModels = gwProbe?.ok ? gwProbe.models : [];
    const isGateway = this.draft.phase1.backend === 'gateway';
    const curGwModel = this.draft.phase1.gateway_model;
    const curGwInList = gwModels.some((m) => m.id === curGwModel);
    const curP2GwModel = this.draft.phase2.gateway_model;
    const curP2GwProto = this.draft.phase2.gateway_protocol ?? '';
    const curP2GwInList = gwModels.some((m) => m.id === curP2GwModel);
    const effectiveP2GwModel = curP2GwModel.trim() || curGwModel.trim();
    const periodicMinutes = this.draft.auto_consolidate.periodic_interval_minutes ?? 0;
    const periodicEnabled = periodicMinutes !== 0;
    const effectivePeriodicMinutes =
      periodicMinutes > 0 ? periodicMinutes : this.lastNonZeroPeriodicMinutes;
    const periodicWindowEnabled = Boolean(this.draft.auto_consolidate.periodic_window_enabled);
    const periodicWindowStart = this.draft.auto_consolidate.periodic_window_start ?? '09:00';
    const periodicWindowEnd = this.draft.auto_consolidate.periodic_window_end ?? '23:00';
    const periodicStatus = data.periodic_sync ?? null;
    const nativeAutomationPrompt = buildNativeAutomationPrompt(
      effectivePeriodicMinutes,
      periodicWindowEnabled,
      periodicWindowStart,
      periodicWindowEnd,
    );

    const buildPhase2GwModelOptions = () => {
      let html = `<option value="" ${!this.draftPhase2GwModelCustom && curP2GwModel === '' ? 'selected' : ''}>跟随 Phase 1 模型</option>`;
      if (curP2GwModel && !curP2GwInList && !this.draftPhase2GwModelCustom) {
        html += `<option value="${escapeHtml(curP2GwModel)}" selected>${escapeHtml(curP2GwModel)} (当前已保存)</option>`;
      }
      for (const m of gwModels) {
        html += `<option value="${escapeHtml(m.id)}" ${!this.draftPhase2GwModelCustom && curP2GwModel === m.id ? 'selected' : ''}>${escapeHtml(
          formatGatewayModelLabel(m),
        )}</option>`;
      }
      html += `<option value="${CUSTOM_SENTINEL}" ${this.draftPhase2GwModelCustom ? 'selected' : ''}>手动输入精确 ID…</option>`;
      return html;
    };

    const buildGatewayModelOptions = () => {
      const placeholderSelected = !this.draftGatewayModelCustom && curGwModel === '';
      let html = `<option value="" ${placeholderSelected ? 'selected' : ''}>请选择网关精确模型 ID</option>`;
      if (curGwModel && !curGwInList && !this.draftGatewayModelCustom) {
        html += `<option value="${escapeHtml(curGwModel)}" selected>${escapeHtml(curGwModel)} (当前已保存，网关未返回)</option>`;
      }
      for (const m of gwModels) {
        const selected = !this.draftGatewayModelCustom && curGwModel === m.id;
        html += `<option value="${escapeHtml(m.id)}" ${selected ? 'selected' : ''}>${escapeHtml(
          formatGatewayModelLabel(m),
        )}</option>`;
      }
      html += `<option value="${CUSTOM_SENTINEL}" ${this.draftGatewayModelCustom ? 'selected' : ''}>手动输入精确 ID…</option>`;
      return html;
    };

    const renderOverrideBadge = (ov: EnvOverrideInfo | null) =>
      ov
        ? `<div class="env-override-badge">${ICONS.warning}<span>环境变量覆盖中：<span class="mono">${escapeHtml(
            ov.env_var,
          )}=${escapeHtml(ov.value)}</span></span></div>`
        : '';

    const buildModelOptions = (selectedValue: string, isCustom: boolean) => {
      const opts = presets
        .map(
          (m) =>
            `<option value="${escapeHtml(m)}" ${!isCustom && selectedValue === m ? 'selected' : ''}>${escapeHtml(
              m,
            )}</option>`,
        )
        .join('');
      return `${opts}<option value="${CUSTOM_SENTINEL}" ${isCustom ? 'selected' : ''}>自定义…</option>`;
    };

    this.container.innerHTML = `
      <div class="config-layout">
        <aside class="config-nav" aria-label="设置目录">
          <nav class="config-nav-list">
            <button type="button" class="config-nav-btn ${this.activeNavKey === 'p1' ? 'active' : ''}" data-cfg-jump="p1">
              <span>整理引擎（第一步）</span>
              <span class="tag ${isGateway ? 'tag-accent' : 'tag-neutral'}">${isGateway ? '网关' : '原生'}</span>
            </button>
            <button type="button" class="config-nav-btn ${this.activeNavKey === 'auto' ? 'active' : ''}" data-cfg-jump="auto">
              <span>自动与定时同步</span>
              <span class="tag ${this.draft.auto_consolidate.enabled ? 'tag-jade' : 'tag-neutral'}">${
                this.draft.auto_consolidate.enabled
                  ? periodicEnabled
                    ? `每${formatIntervalLabel(periodicMinutes)}`
                    : '已开启'
                  : '已暂停'
              }</span>
            </button>
            <button type="button" class="config-nav-btn ${this.activeNavKey === 'p2' ? 'active' : ''}" data-cfg-jump="p2">
              <span>手册合并（第二步）</span>
            </button>
            <button type="button" class="config-nav-btn ${this.activeNavKey === 'external' ? 'active' : ''}" data-cfg-jump="external">
              <span>外部工具会话</span>
              <span class="tag ${extEnabledCount > 0 ? 'tag-jade' : 'tag-neutral'}">${extEnabledCount}/3</span>
            </button>
            <button type="button" class="config-nav-btn ${this.activeNavKey === 'update' ? 'active' : ''}" data-cfg-jump="update">
              <span>版本与更新</span>
              ${data.runtime?.binary_stale ? `<span class="tag tag-brass">待重启</span>` : ''}
            </button>
          </nav>

          <div class="config-nav-meta">
            <span>配置文件位置</span>
            <span class="mono config-path-val">${escapeHtml(data.config_path)}</span>
            <span>保存后立即生效，无需重启 Antigravity。</span>
            ${
              overrideCount > 0
                ? `<span class="text-brass">当前有 ${overrideCount} 项环境变量覆盖生效中</span>`
                : ''
            }
          </div>
        </aside>

        <div class="config-main">
          <div class="config-intro-card">
            <div class="config-intro-title">30 秒看懂记忆整理的两步流程</div>
            <ul class="config-intro-list">
              <li><strong>第一步 · 粗提炼（Phase 1）</strong>：把聊完的每条对话分别浓缩成小摘要，用速度快、省额度的模型即可。</li>
              <li><strong>第二步 · 精汇总（Phase 2）</strong>：把所有小摘要和手动笔记去重合写成「全局手册」与「项目手册」，建议用更稳的模型。</li>
              <li><strong>新手建议</strong>：保持默认「原生模式」即可零配置开箱即用；想在后台完全无感自动定时同步，请在第一步切换为「网关直连」。</li>
            </ul>
          </div>

          ${
            overrideCount > 0
              ? `<div class="banner banner-warning">
                  ${ICONS.warning}
                  <span>检测到 <strong>${overrideCount}</strong> 项环境变量正在覆盖配置文件（优先级：环境变量 &gt; config.json &gt; 默认值）。修改下方表单仍可保存至磁盘，但运行时将以环境变量为准。</span>
                </div>`
              : ''
          }

          ${
            this.validationError
              ? `<div class="banner banner-danger">${ICONS.warning}<span>${escapeHtml(
                  this.validationError,
                )}</span></div>`
              : ''
          }

          <section class="config-section" id="cfg-card-p1">
            <div class="config-section-head">
              <h3 class="config-section-title">第一步 · 整理引擎与粗提炼（Phase 1）</h3>
              <span class="tag ${isGateway ? 'tag-accent' : 'tag-neutral'}">${isGateway ? '网关直连' : 'Antigravity 原生'}</span>
            </div>

            <div class="form-row">
              <label class="form-label" for="cfg-p1-backend">
                <span>模型运行方式</span>
                <span class="form-hint">原生模式：免配置，直接使用 Antigravity 内置模型；网关模式：直连本地/外部 API，支持后台全自动静默定时整理</span>
              </label>
              <div class="form-control">
                <select id="cfg-p1-backend" class="select-input input-wide" data-cfg-p1-backend>
                  <option value="native" ${this.draft.phase1.backend === 'native' ? 'selected' : ''}>
                    Antigravity 原生模型（零配置，推荐新手）
                  </option>
                  <option value="gateway" ${this.draft.phase1.backend === 'gateway' ? 'selected' : ''}>
                    连接外部/本地 API 网关（支持全自动后台定时同步）
                  </option>
                </select>
                ${renderOverrideBadge(ovP1Backend)}
              </div>
            </div>

            ${
              this.draft.phase1.backend === 'native'
                ? `
                  <div class="form-row">
                    <label class="form-label" for="cfg-p1-native-model">
                      <span>单条对话摘要模型</span>
                      <span class="form-hint">负责逐条阅读历史对话并提炼小摘要，推荐轻量档位（Low）更快省额度</span>
                    </label>
                    <div class="form-control">
                      <div class="form-inline">
                        <select id="cfg-p1-native-model" class="select-input input-med" data-cfg-p1-native-select>
                          ${buildModelOptions(this.draft.phase1.native_model, this.draftPhase1NativeCustom)}
                        </select>
                        ${
                          this.draftPhase1NativeCustom
                            ? `<input
                                type="text"
                                class="text-input input-med"
                                data-cfg-p1-native-custom
                                value="${escapeHtml(this.draft.phase1.native_model)}"
                                placeholder="输入原生模型名称"
                              />`
                            : ''
                        }
                      </div>
                      ${renderOverrideBadge(ovP1NativeModel)}
                    </div>
                  </div>
                `
                : `
                  <div class="form-row">
                    <label class="form-label" for="cfg-p1-gw-url">
                      <span>API 网关地址</span>
                      <span class="form-hint">例如本机代理 http://127.0.0.1:8241 或任意兼容 OpenAI / Anthropic 的地址（本机地址自动绕过系统代理）</span>
                    </label>
                    <div class="form-control">
                      <div class="form-inline">
                        <input
                          id="cfg-p1-gw-url"
                          type="text"
                          class="text-input mono input-med"
                          data-cfg-p1-gw-url
                          value="${escapeHtml(this.draft.phase1.gateway_url)}"
                          placeholder="http://127.0.0.1:8241"
                        />
                        <button type="button" class="btn btn-primary" data-cfg-gw-fetch ${
                          vm.fetchingGatewayModels ? 'disabled' : ''
                        }>
                          ${vm.fetchingGatewayModels ? '正在连接…' : '连接并获取模型'}
                        </button>
                      </div>
                      ${renderOverrideBadge(ovP1GwUrl)}
                    </div>
                  </div>

                  <div class="form-row">
                    <label class="form-label" for="cfg-p1-gw-key-env">
                      <span>API Key 环境变量名（可选）</span>
                      <span class="form-hint">为了安全不存明文密码：这里只填环境变量名（如 DEEPSEEK_API_KEY）；本机免鉴权网关留空即可</span>
                    </label>
                    <div class="form-control">
                      <input
                        id="cfg-p1-gw-key-env"
                        type="text"
                        class="text-input mono input-med"
                        data-cfg-p1-gw-key-env
                        value="${escapeHtml(this.draft.phase1.gateway_api_key_env)}"
                        placeholder="留空（本机网关免鉴权）"
                      />
                      ${renderOverrideBadge(ovP1GwKeyEnv)}
                    </div>
                  </div>

                  ${
                    gwProbe
                      ? gwProbe.ok
                        ? `<div class="banner banner-info">
                            <span>已连接 <span class="mono">${escapeHtml(gwProbe.endpoint)}</span>（${gwProbe.latency_ms}ms），拉取到 <strong>${gwModels.length}</strong> 个可用模型。选好模型后记得点击底部「保存配置」。</span>
                          </div>`
                        : `<div class="banner banner-danger">
                            ${ICONS.warning}
                            <span>连接失败：${escapeHtml(gwProbe.error || '未知错误')}</span>
                          </div>`
                      : `<div class="muted">先填好网关地址（远程地址会自动保存后再探测），再点「连接并获取模型」挑选要用的模型。</div>`
                  }

                  <div class="form-row">
                    <label class="form-label" for="cfg-p1-gw-model">
                      <span>粗提炼使用的网关模型</span>
                      <span class="form-hint">原样透传所选精确模型 ID，不做额外别名转换</span>
                    </label>
                    <div class="form-control">
                      <div class="form-inline">
                        ${
                          gwModels.length > 0
                            ? `<select id="cfg-p1-gw-model" class="select-input mono input-wide" data-cfg-p1-gw-model-select>
                                ${buildGatewayModelOptions()}
                              </select>`
                            : ''
                        }
                        ${
                          gwModels.length === 0 || this.draftGatewayModelCustom
                            ? `<input
                                id="${gwModels.length === 0 ? 'cfg-p1-gw-model' : 'cfg-p1-gw-model-custom'}"
                                type="text"
                                class="text-input mono input-wide"
                                data-cfg-p1-gw-model-input
                                value="${escapeHtml(this.draft.phase1.gateway_model)}"
                                placeholder="${
                                  gwModels.length === 0
                                    ? '先点「连接并获取模型」拉取列表'
                                    : '输入网关精确模型 ID'
                                }"
                              />`
                            : ''
                        }
                      </div>
                      ${renderOverrideBadge(ovP1GwModel)}
                    </div>
                  </div>

                  <div class="form-row">
                    <label class="form-label" for="cfg-p1-gw-proto">
                      <span>API 接口格式</span>
                      <span class="form-hint">按网关支持的协议选择：大多数中转/Ollama 选 OpenAI Chat，支持 Responses 的选第一项</span>
                    </label>
                    <div class="form-control">
                      <select id="cfg-p1-gw-proto" class="select-input input-wide" data-cfg-p1-gw-proto>
                        <option value="openai_responses" ${
                          this.draft.phase1.gateway_protocol === 'openai_responses' ? 'selected' : ''
                        }>OpenAI Responses (/v1/responses，严格 JSON Schema)</option>
                        <option value="anthropic_messages" ${
                          this.draft.phase1.gateway_protocol === 'anthropic_messages' ? 'selected' : ''
                        }>Anthropic Messages (/v1/messages)</option>
                        <option value="openai_chat" ${
                          this.draft.phase1.gateway_protocol === 'openai_chat' ? 'selected' : ''
                        }>OpenAI Chat Completions (/v1/chat/completions，最通用)</option>
                      </select>
                      ${renderOverrideBadge(ovP1GwProto)}
                    </div>
                  </div>

                  <div class="form-row">
                    <label class="form-label">
                      <span>粗提炼时关闭深度思考</span>
                      <span class="form-hint">单条对话摘要不需要复杂推理，关闭思考可显著提速并降低开销</span>
                    </label>
                    <div class="form-control">
                      <label class="switch">
                        <input type="checkbox" data-cfg-p1-no-think ${this.draft.phase1.disable_thinking ? 'checked' : ''} />
                        <span class="switch-track"></span>
                        <span>${this.draft.phase1.disable_thinking ? '已关闭思考（推荐）' : '使用模型默认思考'}</span>
                      </label>
                    </div>
                  </div>

                  <div class="form-row">
                    <label class="form-label" for="cfg-p1-concurrency">
                      <span>同时处理的对话数（并发）</span>
                      <span class="form-hint">一次并行摘要几条对话（1–8）；如果接口容易限流，调小到 2–3 即可</span>
                    </label>
                    <div class="form-control">
                      <div class="form-inline">
                        <input
                          id="cfg-p1-concurrency"
                          type="number"
                          min="1"
                          max="8"
                          step="1"
                          class="text-input input-narrow"
                          data-cfg-p1-concurrency
                          value="${this.draft.phase1.concurrency}"
                        />
                        <span class="muted">条并发</span>
                      </div>
                      ${renderOverrideBadge(ovP1Concurrency)}
                    </div>
                  </div>

                  <div class="form-row">
                    <label class="form-label">
                      <span>网关连不上时自动兜底</span>
                      <span class="form-hint">手动跑 /cortext-consolidate 时自动改用原生模型；后台定时任务则静默跳过不打扰</span>
                    </label>
                    <div class="form-control">
                      <label class="switch">
                        <input type="checkbox" data-cfg-p1-fallback ${
                          this.draft.phase1.fallback_to_native ? 'checked' : ''
                        } />
                        <span class="switch-track"></span>
                        <span>${this.draft.phase1.fallback_to_native ? '自动降级到原生模型' : '直接报错中止'}</span>
                      </label>
                    </div>
                  </div>
                `
            }
          </section>

          <section class="config-section" id="cfg-card-auto">
            <div class="config-section-head">
              <h3 class="config-section-title">自动整理与定时同步</h3>
              <span class="tag ${isGateway ? 'tag-accent' : 'tag-neutral'}">${isGateway ? '后台无头直连' : '原生子代理'}</span>
            </div>

            <div class="form-row">
              <label class="form-label">
                <span>自动整理总开关</span>
                <span class="form-hint">${
                  isGateway
                    ? '开启后，满足下方定时同步或新对话门槛时，自动在后台把对话浓缩进手册'
                    : '开启后，开新对话且达到门槛时自动派轻量后台代理整理；关闭后仅响应手动 /cortext-consolidate'
                }</span>
              </label>
              <div class="form-control">
                <label class="switch">
                  <input type="checkbox" data-cfg-enabled ${this.draft.auto_consolidate.enabled ? 'checked' : ''} />
                  <span class="switch-track"></span>
                  <span>${this.draft.auto_consolidate.enabled ? '已开启' : '已暂停（仅手动整理）'}</span>
                </label>
                ${renderOverrideBadge(ovEnabled)}
              </div>
            </div>

            <div class="config-subblock" id="cfg-periodic-block">
              <div class="config-subblock-head">
                <span class="config-subblock-title">定时把对话同步进 Cortext（内置轻量定时器）</span>
                <span class="tag ${
                  this.draft.auto_consolidate.enabled && periodicEnabled ? 'tag-jade' : 'tag-neutral'
                }" data-cfg-periodic-badge>${
                  !this.draft.auto_consolidate.enabled
                    ? '总开关已暂停'
                    : periodicEnabled
                      ? periodicMinutes > 0
                        ? `每 ${formatIntervalLabel(periodicMinutes)}${
                            periodicWindowEnabled
                              ? ` · ${periodicWindowStart || '--:--'}–${periodicWindowEnd || '--:--'}`
                              : ' · 全天候'
                          }`
                        : '间隔待填写'
                      : '未开启'
                }</span>
              </div>

              <div class="form-row">
                <label class="form-label">
                  <span>定时同步开关</span>
                  <span class="form-hint">无需等待新开对话：Antigravity 运行期间按固定间隔检查已完成对话与外部会话，无新内容零消耗</span>
                </label>
                <div class="form-control">
                  <label class="switch">
                    <input type="checkbox" data-cfg-periodic-enabled ${periodicEnabled ? 'checked' : ''} />
                    <span class="switch-track"></span>
                    <span>${periodicEnabled ? '已开启定时同步' : '关闭（仅在开新对话时检查）'}</span>
                  </label>
                  ${renderOverrideBadge(ovPeriodicInterval)}
                </div>
              </div>

              ${
                periodicEnabled
                  ? `
                    <div class="form-row">
                      <label class="form-label" for="cfg-periodic-interval">
                        <span>同步检查间隔</span>
                        <span class="form-hint">每隔多少分钟检查一次并同步闲置会话（1–10080 分钟，推荐 30 或 60 分钟）</span>
                      </label>
                      <div class="form-control">
                        <div class="form-inline">
                          <input
                            id="cfg-periodic-interval"
                            type="number"
                            min="1"
                            max="10080"
                            step="1"
                            class="text-input input-narrow"
                            data-cfg-periodic-interval
                            value="${periodicMinutes > 0 ? periodicMinutes : ''}"
                          />
                          <span class="muted">分钟</span>
                        </div>
                        <div class="preset-chips">
                          ${PERIODIC_INTERVAL_PRESETS.map(
                            (m) =>
                              `<button type="button" class="preset-chip ${
                                periodicMinutes === m ? 'is-active' : ''
                              }" data-cfg-periodic-preset="${m}">每 ${escapeHtml(formatIntervalLabel(m))}</button>`,
                          ).join('')}
                        </div>
                      </div>
                    </div>

                    <div class="form-row">
                      <label class="form-label">
                        <span>限定运行时间段</span>
                        <span class="form-hint">可选：只允许在每天指定本地时间段内自动定时同步，避免非工作时段或高负载时段打扰</span>
                      </label>
                      <div class="form-control">
                        <label class="switch">
                          <input type="checkbox" data-cfg-periodic-window-enabled ${
                            periodicWindowEnabled ? 'checked' : ''
                          } />
                          <span class="switch-track"></span>
                          <span>${periodicWindowEnabled ? '仅在指定时间段内同步' : '全天候运行（不限时段）'}</span>
                        </label>
                        ${renderOverrideBadge(ovPeriodicWindowEnabled)}
                      </div>
                    </div>

                    ${
                      periodicWindowEnabled
                        ? `
                          <div class="form-row">
                            <label class="form-label" for="cfg-periodic-win-start">
                              <span>允许同步的时间段</span>
                              <span class="form-hint">按本机 24 小时当地时间判断；支持跨午夜（例如 22:00 至 06:00 仅在夜间同步）</span>
                            </label>
                            <div class="form-control">
                              <div class="form-inline">
                                <input
                                  id="cfg-periodic-win-start"
                                  type="time"
                                  class="text-input time-input"
                                  data-cfg-periodic-window-start
                                  value="${escapeHtml(periodicWindowStart)}"
                                />
                                <span class="muted">至</span>
                                <input
                                  id="cfg-periodic-win-end"
                                  type="time"
                                  class="text-input time-input"
                                  data-cfg-periodic-window-end
                                  value="${escapeHtml(periodicWindowEnd)}"
                                />
                              </div>
                              <div class="preset-chips">
                                ${PERIODIC_WINDOW_PRESETS.map(
                                  (p) =>
                                    `<button type="button" class="preset-chip ${
                                      periodicWindowStart === p.start && periodicWindowEnd === p.end
                                        ? 'is-active'
                                        : ''
                                    }" data-cfg-window-preset-start="${p.start}" data-cfg-window-preset-end="${p.end}">${escapeHtml(
                                      p.label,
                                    )}</button>`,
                                ).join('')}
                              </div>
                              ${renderOverrideBadge(ovPeriodicWindowStart)}
                              ${renderOverrideBadge(ovPeriodicWindowEnd)}
                            </div>
                          </div>
                        `
                        : ''
                    }

                    ${
                      isGateway
                        ? `<div class="banner banner-info" data-cfg-periodic-status-banner>
                            <span data-cfg-periodic-status-text>
                              <strong>网关后台定时已就绪</strong>：每 ${escapeHtml(formatIntervalLabel(effectivePeriodicMinutes))} 自动扫描闲置对话与外部会话${
                                periodicWindowEnabled
                                  ? `（仅在 ${escapeHtml(periodicWindowStart || '--:--')}–${escapeHtml(periodicWindowEnd || '--:--')} 运行${
                                      periodicStatus && !dirty
                                        ? periodicStatus.in_window_now
                                          ? '，当前在时段内'
                                          : '，当前不在时段内'
                                        : ''
                                    }）`
                                  : '（全天候）'
                              }。${
                                periodicStatus?.last_periodic_trigger_at
                                  ? ` 上次定时同步：${escapeHtml(
                                      formatLocalTime(periodicStatus.last_periodic_trigger_at, true),
                                    )}。`
                                  : ''
                              }
                            </span>
                          </div>`
                        : `<div class="automation-helper" data-cfg-native-automation-box>
                            <div class="form-hint">
                              <strong>原生模式提示</strong>：原生模式不持有外部 API Key，后台插件无法独自调模型。推荐一键复制下方口令发给 Antigravity，用官方 <span class="mono">/automation</span> 建立定时整理；或在上方第一步切到「API 网关」实现插件内全自动静默同步。
                            </div>
                            <div class="automation-prompt-box" data-cfg-automation-prompt>${escapeHtml(
                              nativeAutomationPrompt,
                            )}</div>
                            <div class="form-inline">
                              <button type="button" class="btn btn-sm btn-primary" data-cfg-copy-automation>
                                ${this.automationCopied ? '已复制口令！' : '复制 /automation 定时口令'}
                              </button>
                              <button type="button" class="btn btn-sm" data-cfg-jump="p1">切到网关模式</button>
                            </div>
                          </div>`
                    }
                  `
                  : ''
              }
            </div>

            ${
              isGateway
                ? `
                  <div class="form-row">
                    <label class="form-label">
                      <span>后台执行模型（复用网关）</span>
                      <span class="form-hint">网关模式下直接使用第一步与第二步选定的网关模型，无需启动对话子代理</span>
                    </label>
                    <div class="form-control">
                      <div class="form-inline">
                        <span class="tag tag-neutral">第一步 · 粗提炼</span>
                        <span class="mono" data-cfg-auto-p1-model>${escapeHtml(curGwModel.trim() || '未选择')}</span>
                        <button type="button" class="btn btn-sm" data-cfg-jump="p1">调整</button>
                      </div>
                      <div class="form-inline">
                        <span class="tag tag-neutral">第二步 · 精汇总</span>
                        <span class="mono" data-cfg-auto-p2-model>${escapeHtml(effectiveP2GwModel || '未选择')}</span>
                        <span class="muted" data-cfg-auto-p2-follow>${curP2GwModel.trim() ? '' : '（跟随第一步）'}</span>
                        <button type="button" class="btn btn-sm" data-cfg-jump="p2">调整</button>
                      </div>
                      ${
                        this.draft.phase1.fallback_to_native
                          ? '<span class="form-hint">后台无头任务无法拉起子代理，网关不可用时本次定时/自动触发会静默跳过。</span>'
                          : ''
                      }
                    </div>
                  </div>
                `
                : `
                  <div class="form-row">
                    <label class="form-label" for="cfg-auto-model">
                      <span>后台自动整理模型</span>
                      <span class="form-hint">开新对话触发自动整理时，派出的后台轻量代理所用模型（默认 Low 档位）</span>
                    </label>
                    <div class="form-control">
                      <div class="form-inline">
                        <select id="cfg-auto-model" class="select-input input-med" data-cfg-auto-select>
                          ${buildModelOptions(this.draft.auto_consolidate.model, this.draftAutoCustom)}
                        </select>
                        ${
                          this.draftAutoCustom
                            ? `<input
                                type="text"
                                class="text-input input-med"
                                data-cfg-auto-custom
                                value="${escapeHtml(this.draft.auto_consolidate.model)}"
                                placeholder="输入自定义模型名称"
                              />`
                            : ''
                        }
                      </div>
                      ${renderOverrideBadge(ovAutoModel)}
                    </div>
                  </div>
                `
            }

            <div class="form-row">
              <label class="form-label" for="cfg-min-sessions">
                <span>攒够多少条对话触发</span>
                <span class="form-hint">${
                  isGateway
                    ? '开新对话检查时，全部仓库未整理对话累计达到此数量即自动整理（默认 5 条）'
                    : '开新对话检查时，当前项目未整理对话累计达到此数量即自动整理（默认 5 条）'
                }</span>
              </label>
              <div class="form-control">
                <div class="form-inline">
                  <input
                    id="cfg-min-sessions"
                    type="number"
                    min="1"
                    step="1"
                    class="text-input input-narrow"
                    data-cfg-min-sessions
                    value="${this.draft.auto_consolidate.min_sessions}"
                  />
                  <span class="muted">条对话</span>
                </div>
                ${renderOverrideBadge(ovMinSessions)}
              </div>
            </div>

            <div class="form-row">
              <label class="form-label" for="cfg-max-hours">
                <span>最长隔多久触发一次</span>
                <span class="form-hint">没攒够条数也没关系：只要有未整理对话且距上次整理超过此时长就会触发；填 0 表示关闭按时间触发</span>
              </label>
              <div class="form-control">
                <div class="form-inline">
                  <input
                    id="cfg-max-hours"
                    type="number"
                    min="0"
                    step="1"
                    class="text-input input-narrow"
                    data-cfg-max-hours
                    value="${this.draft.auto_consolidate.max_hours}"
                  />
                  <span class="muted">小时</span>
                </div>
                ${renderOverrideBadge(ovMaxHours)}
              </div>
            </div>

            <div class="form-row">
              <label class="form-label" for="cfg-cooldown">
                <span>防抖冷却期</span>
                <span class="form-hint">两次自动整理之间的最短间隔（1–10080 分钟，默认 60 分钟），防止频繁重复触发</span>
              </label>
              <div class="form-control">
                <div class="form-inline">
                  <input
                    id="cfg-cooldown"
                    type="number"
                    min="1"
                    max="10080"
                    step="1"
                    class="text-input input-narrow"
                    data-cfg-cooldown
                    value="${this.draft.auto_consolidate.cooldown_minutes}"
                  />
                  <span class="muted">分钟</span>
                </div>
                ${renderOverrideBadge(ovCooldown)}
              </div>
            </div>

            <div class="form-row">
              <label class="form-label" for="cfg-min-idle">
                <span>对话静默多久算“聊完了”</span>
                <span class="form-hint">一段对话最后一次更新后安静超过该时长才会被整理，避免把正在进行的聊天截断（默认 10 分钟，0 = 立即）</span>
              </label>
              <div class="form-control">
                <div class="form-inline">
                  <input
                    id="cfg-min-idle"
                    type="number"
                    min="0"
                    max="10080"
                    step="1"
                    class="text-input input-narrow"
                    data-cfg-min-idle
                    value="${this.draft.auto_consolidate.min_idle_minutes ?? 10}"
                  />
                  <span class="muted">分钟</span>
                </div>
                ${renderOverrideBadge(ovMinIdle)}
              </div>
            </div>

            <div class="form-row">
              <label class="form-label" for="cfg-max-fail">
                <span>异常对话最多重试几次</span>
                <span class="form-hint">某条对话连续提炼失败达到此次数后自动跳过，不再死循环消耗额度（1–100 次，默认 3 次）</span>
              </label>
              <div class="form-control">
                <div class="form-inline">
                  <input
                    id="cfg-max-fail"
                    type="number"
                    min="1"
                    max="100"
                    step="1"
                    class="text-input input-narrow"
                    data-cfg-max-fail
                    value="${this.draft.auto_consolidate.max_fail_count ?? 3}"
                  />
                  <span class="muted">次</span>
                </div>
                ${renderOverrideBadge(ovMaxFail)}
              </div>
            </div>
          </section>

          <section class="config-section" id="cfg-card-p2">
            <div class="config-section-head">
              <h3 class="config-section-title">第二步 · 最终手册合并（Phase 2）</h3>
              <span class="tag ${isGateway ? 'tag-accent' : 'tag-neutral'}">${isGateway ? '网关直连（自动与手动）' : '原生模型'}</span>
            </div>

            ${
              isGateway
                ? `
                  <div class="form-row">
                    <label class="form-label" for="cfg-p2-gw-model">
                      <span>精汇总使用的网关模型（可选）</span>
                      <span class="form-hint">留空则与第一步用同一个模型；也可单独选更强的模型专门写最终手册</span>
                    </label>
                    <div class="form-control">
                      <div class="form-inline">
                        <select id="cfg-p2-gw-model" class="select-input mono input-wide" data-cfg-p2-gw-model-select>
                          ${buildPhase2GwModelOptions()}
                        </select>
                        ${
                          this.draftPhase2GwModelCustom
                            ? `<input
                                type="text"
                                class="text-input mono input-med"
                                data-cfg-p2-gw-model-input
                                value="${escapeHtml(this.draft.phase2.gateway_model)}"
                                placeholder="输入第二步精确模型 ID"
                              />`
                            : ''
                        }
                      </div>
                      ${renderOverrideBadge(ovP2GwModel)}
                    </div>
                  </div>

                  <div class="form-row">
                    <label class="form-label" for="cfg-p2-gw-proto">
                      <span>第二步接口协议（可选）</span>
                      <span class="form-hint">留空则沿用第一步协议（当前：${escapeHtml(this.draft.phase1.gateway_protocol)}）</span>
                    </label>
                    <div class="form-control">
                      <select id="cfg-p2-gw-proto" class="select-input input-wide" data-cfg-p2-gw-proto>
                        <option value="" ${!curP2GwProto ? 'selected' : ''}>跟随第一步 (${escapeHtml(this.draft.phase1.gateway_protocol)})</option>
                        <option value="openai_responses" ${curP2GwProto === 'openai_responses' ? 'selected' : ''}>OpenAI Responses (/v1/responses)</option>
                        <option value="anthropic_messages" ${curP2GwProto === 'anthropic_messages' ? 'selected' : ''}>Anthropic Messages (/v1/messages)</option>
                        <option value="openai_chat" ${curP2GwProto === 'openai_chat' ? 'selected' : ''}>OpenAI Chat Completions (/v1/chat/completions)</option>
                      </select>
                      ${renderOverrideBadge(ovP2GwProto)}
                    </div>
                  </div>

                  <div class="form-row">
                    <label class="form-label">
                      <span>精汇总时关闭思考</span>
                      <span class="form-hint">写最终双层手册需要去重和取舍，建议保持开启思考以保证手册质量</span>
                    </label>
                    <div class="form-control">
                      <label class="switch">
                        <input type="checkbox" data-cfg-p2-no-think ${this.draft.phase2.disable_thinking ? 'checked' : ''} />
                        <span class="switch-track"></span>
                        <span>${this.draft.phase2.disable_thinking ? '已禁用思考' : '启用模型思考（推荐）'}</span>
                      </label>
                      ${renderOverrideBadge(ovP2NoThink)}
                    </div>
                  </div>

                  <div class="form-row">
                    <label class="form-label" for="cfg-p2-effort">
                      <span>推理强度</span>
                      <span class="form-hint">仅对 OpenAI Responses (/v1/responses) 协议生效，控制推理深度</span>
                    </label>
                    <div class="form-control">
                      <select id="cfg-p2-effort" class="select-input input-narrow" data-cfg-p2-effort>
                        <option value="low" ${this.draft.phase2.reasoning_effort === 'low' ? 'selected' : ''}>low（快）</option>
                        <option value="medium" ${this.draft.phase2.reasoning_effort === 'medium' ? 'selected' : ''}>medium（均衡）</option>
                        <option value="high" ${this.draft.phase2.reasoning_effort === 'high' ? 'selected' : ''}>high（深入）</option>
                      </select>
                      ${renderOverrideBadge(ovP2Effort)}
                    </div>
                  </div>

                  <div class="form-row">
                    <label class="form-label" for="cfg-manual-model">
                      <span>网关异常时的兜底原生模型</span>
                      <span class="form-hint">仅当你手动执行 /cortext-consolidate 且网关不可用时生效</span>
                    </label>
                    <div class="form-control">
                      <div class="form-inline">
                        <select id="cfg-manual-model" class="select-input input-med" data-cfg-manual-select>
                          ${buildModelOptions(this.draft.manual_consolidate.model, this.draftManualCustom)}
                        </select>
                        ${
                          this.draftManualCustom
                            ? `<input
                                type="text"
                                class="text-input input-med"
                                data-cfg-manual-custom
                                value="${escapeHtml(this.draft.manual_consolidate.model)}"
                                placeholder="输入自定义模型名称"
                              />`
                            : ''
                        }
                      </div>
                      ${renderOverrideBadge(ovManualModel)}
                    </div>
                  </div>
                `
                : `
                  <div class="form-row">
                    <label class="form-label" for="cfg-manual-model">
                      <span>手动整理最终手册模型</span>
                      <span class="form-hint">你在对话里输入 /cortext-consolidate 时，负责汇总改写「全局手册」和「项目手册」的模型（推荐 Medium 档位）</span>
                    </label>
                    <div class="form-control">
                      <div class="form-inline">
                        <select id="cfg-manual-model" class="select-input input-med" data-cfg-manual-select>
                          ${buildModelOptions(this.draft.manual_consolidate.model, this.draftManualCustom)}
                        </select>
                        ${
                          this.draftManualCustom
                            ? `<input
                                type="text"
                                class="text-input input-med"
                                data-cfg-manual-custom
                                value="${escapeHtml(this.draft.manual_consolidate.model)}"
                                placeholder="输入自定义模型名称"
                              />`
                            : ''
                        }
                      </div>
                      ${renderOverrideBadge(ovManualModel)}
                    </div>
                  </div>
                  <div class="muted">
                    提示：如果在第一步切为「连接外部/本地 API 网关」，这里可单独为第二步指定更强的模型与推理强度。
                  </div>
                `
            }
          </section>

          <section class="config-section" id="cfg-card-external">
            <div class="config-section-head">
              <h3 class="config-section-title">外部工具会话（可选自动同步）</h3>
              <span class="tag ${extEnabledCount > 0 ? 'tag-jade' : 'tag-neutral'}">已启用 ${extEnabledCount} / 3</span>
            </div>
            <div class="muted" style="margin-bottom:10px;">
              如果你平时还会用下面这些 AI 编程工具，打开对应开关后，它们的历史聊天也会一并自动同步进 Cortext（<strong>全程严格只读</strong>，绝不修改原软件目录）。关闭时依然可以随时去「会话导入」页手动挑选导入。
            </div>

            <div class="form-row">
              <label class="form-label">
                <span>Claude Code</span>
                <span class="form-hint">默认读取 <span class="mono">~/.claude/projects</span>（跳过 subagents/ 与 sidechain）</span>
              </label>
              <div class="form-control">
                <label class="switch">
                  <input type="checkbox" data-cfg-ext-claude-enabled ${extCfg.claude_code.enabled ? 'checked' : ''} />
                  <span class="switch-track"></span>
                  <span>${extCfg.claude_code.enabled ? '持续自动纳管' : '仅手动导入'}</span>
                </label>
                ${renderOverrideBadge(ovExtClaude)}
                <input
                  type="text"
                  class="text-input mono input-wide"
                  style="margin-top:6px;"
                  data-cfg-ext-claude-roots
                  value="${escapeHtml(extCfg.claude_code.roots.join(', '))}"
                  placeholder="自定义目录（留空使用默认 ~/.claude/projects，多个用逗号分隔）"
                />
              </div>
            </div>

            <div class="form-row">
              <label class="form-label">
                <span>DSH / dsh-tui</span>
                <span class="form-hint">默认读取 <span class="mono">~/.dsh/sessions</span>（支持 v4/旧版多帧 .zstd，自动跳过 subagent 与 dsh-tui 迁移副本）</span>
              </label>
              <div class="form-control">
                <label class="switch">
                  <input type="checkbox" data-cfg-ext-dsh-enabled ${extCfg.dsh.enabled ? 'checked' : ''} />
                  <span class="switch-track"></span>
                  <span>${extCfg.dsh.enabled ? '持续自动纳管' : '仅手动导入'}</span>
                </label>
                ${renderOverrideBadge(ovExtDsh)}
                <input
                  type="text"
                  class="text-input mono input-wide"
                  style="margin-top:6px;"
                  data-cfg-ext-dsh-roots
                  value="${escapeHtml(extCfg.dsh.roots.join(', '))}"
                  placeholder="自定义目录（留空使用 $DSH_TUI_SESSION_ROOT / ~/.dsh/sessions）"
                />
              </div>
            </div>

            <div class="form-row">
              <label class="form-label">
                <span>Codex</span>
                <span class="form-hint">默认读取 <span class="mono">~/.codex/sessions</span>（支持 .jsonl 与 .jsonl.zst，跳过 subagent）</span>
              </label>
              <div class="form-control">
                <div class="form-inline" style="gap:16px;">
                  <label class="switch">
                    <input type="checkbox" data-cfg-ext-codex-enabled ${extCfg.codex.enabled ? 'checked' : ''} />
                    <span class="switch-track"></span>
                    <span>${extCfg.codex.enabled ? '持续自动纳管' : '仅手动导入'}</span>
                  </label>
                  <label class="switch">
                    <input type="checkbox" data-cfg-ext-codex-archived ${extCfg.codex.include_archived ? 'checked' : ''} />
                    <span class="switch-track"></span>
                    <span>包含 archived_sessions</span>
                  </label>
                </div>
                ${renderOverrideBadge(ovExtCodex)}
                ${renderOverrideBadge(ovExtCodexArchived)}
                <input
                  type="text"
                  class="text-input mono input-wide"
                  style="margin-top:6px;"
                  data-cfg-ext-codex-roots
                  value="${escapeHtml(extCfg.codex.roots.join(', '))}"
                  placeholder="自定义目录（留空使用 $CODEX_HOME/sessions / ~/.codex/sessions）"
                />
              </div>
            </div>
          </section>

          <section class="config-section" id="cfg-card-update">
            <div class="config-section-head">
              <h3 class="config-section-title">版本与自动更新</h3>
            </div>

            <div class="form-row">
              <label class="form-label">
                <span>后台自动检查并更新</span>
                <span class="form-hint">SessionStart 按冷却周期静默拉取 GitHub Releases 并自动校验与回滚</span>
              </label>
              <div class="form-control">
                <label class="switch">
                  <input type="checkbox" data-cfg-update-enabled ${this.draft.update.auto_enabled ? 'checked' : ''} />
                  <span class="switch-track"></span>
                  <span>${this.draft.update.auto_enabled ? '已开启' : '仅手动检查'}</span>
                </label>
                ${renderOverrideBadge(ovUpdateEnabled)}
              </div>
            </div>

            <div class="form-row">
              <label class="form-label" for="cfg-update-channel">
                <span>发布渠道</span>
                <span class="form-hint">Stable 仅稳定版；Beta 包含预发布版本</span>
              </label>
              <div class="form-control">
                <select id="cfg-update-channel" class="select-input input-med" data-cfg-update-channel>
                  <option value="stable" ${this.draft.update.channel === 'stable' ? 'selected' : ''}>Stable (稳定版)</option>
                  <option value="beta" ${this.draft.update.channel === 'beta' ? 'selected' : ''}>Beta (含预发布)</option>
                </select>
                ${renderOverrideBadge(ovUpdateChannel)}
              </div>
            </div>

            <div class="form-row">
              <label class="form-label" for="cfg-update-interval">
                <span>后台检查间隔</span>
                <span class="form-hint">控制自动检查冷却时间（&ge; 1 小时）</span>
              </label>
              <div class="form-control">
                <div class="form-inline">
                  <input
                    id="cfg-update-interval"
                    type="number"
                    min="1"
                    step="1"
                    class="text-input input-narrow"
                    data-cfg-update-interval
                    value="${this.draft.update.check_interval_hours}"
                  />
                  <span class="muted">小时</span>
                </div>
              </div>
            </div>

            ${this.renderUpdateStatus(vm)}
          </section>

          <footer class="config-dock ${dirty ? 'is-dirty' : ''}" data-cfg-dock>
            <span class="config-dock-status" data-cfg-dirty-text>
              ${dirty ? '存在未保存的更改' : '已与磁盘配置同步'}
            </span>
            <div class="row-actions">
              <button type="button" class="btn" data-cfg-reset ${vm.saving ? 'disabled' : ''}>恢复默认</button>
              <button type="button" class="btn btn-primary" data-cfg-save ${vm.saving ? 'disabled' : ''}>
                ${vm.saving ? '正在保存…' : '保存配置'}
              </button>
            </div>
          </footer>
        </div>
      </div>
    `;

    this.bindEvents(presets);
  }

  private renderUpdateStatus(vm: ConfigViewModel): string {
    const chk = vm.updateCheck;
    const rt = vm.data?.runtime;
    const stale = Boolean(rt?.binary_stale);
    const busy = vm.checkingUpdate || vm.updatingTarget !== null || vm.restarting;
    const agy = chk?.agy_cortext;
    const eng = chk?.engram;

    const staleBanner = stale
      ? `<div class="banner banner-warning">
          ${ICONS.warning}
          <span>检测到磁盘上的 <span class="mono">agy-cortext</span> 二进制已更新（${escapeHtml(
            rt?.stale_reason === 'deleted' ? '旧二进制已替换' : '磁盘文件已变更',
          )}）。Unix 上可点击「重启后端服务」原地热切换；Windows 请在 Antigravity 中重新连接 MCP 服务。</span>
        </div>`
      : '';

    const runtimeLine = rt
      ? `<div class="runtime-row" title="${escapeHtml(rt.binary_path || '')}">
          <span>当前运行后端</span>
          <span class="mono">v${escapeHtml(rt.running_version)}</span>
          ${
            stale
              ? '<span class="tag tag-brass">待重启切换</span>'
              : '<span class="tag tag-jade">与磁盘同步</span>'
          }
        </div>`
      : '';

    const summaryRows = chk
      ? `
        <div class="meta-grid">
          <div class="meta-item">
            <span class="meta-key">agy-cortext 版本</span>
            <span class="meta-val mono">
              v${escapeHtml(agy?.current_version || '?')}
              ${
                agy?.update_available
                  ? `（可升至 <strong>${escapeHtml(agy.latest_tag || agy.latest_version || '')}</strong>）`
                  : agy?.error
                    ? '（检查失败）'
                    : '（已是最新）'
              }
            </span>
          </div>
          <div class="meta-item">
            <span class="meta-key">engram 依赖版本</span>
            <span class="meta-val mono">
              ${eng?.current_version ? `v${escapeHtml(eng.current_version)}` : '未检测到'}
              ${
                eng?.update_available
                  ? `（可升至 <strong>${escapeHtml(eng.latest_tag || eng.latest_version || '')}</strong>）`
                  : eng?.error
                    ? '（检查失败）'
                    : eng
                      ? '（已是最新）'
                      : ''
              }
            </span>
          </div>
          <div class="meta-item meta-item-full">
            <span class="meta-key">上次检查时间</span>
            <span class="meta-val">${escapeHtml(formatLocalTime(chk.checked_at, true))}</span>
          </div>
          ${
            agy?.error
              ? `<div class="meta-item meta-item-full"><span class="meta-key">agy-cortext 错误</span><span class="meta-val meta-val-wrap text-danger">${escapeHtml(
                  agy.error,
                )}</span></div>`
              : ''
          }
          ${
            eng?.error
              ? `<div class="meta-item meta-item-full"><span class="meta-key">engram 错误</span><span class="meta-val meta-val-wrap text-danger">${escapeHtml(
                  eng.error,
                )}</span></div>`
              : ''
          }
          ${
            agy?.release_notes
              ? `<div class="meta-item meta-item-full"><span class="meta-key">更新说明</span><span class="meta-val meta-val-wrap">${escapeHtml(
                  agy.release_notes,
                )}</span></div>`
              : ''
          }
        </div>
      `
      : `<div class="muted">点击「检查更新」查询 Onyu1551/agy-cortext 与 engram 最新 GitHub Release。</div>`;

    const persistedErr =
      !vm.updateFeedback &&
      chk?.last_error &&
      (chk.last_status === 'permission_denied' ||
        chk.last_status === 'update_failed' ||
        chk.last_status === 'background_failed')
        ? chk.last_error
        : null;

    const feedbackBanner = vm.updateFeedback
      ? `<div class="banner ${vm.updateFeedback.ok ? 'banner-info' : 'banner-danger'} update-feedback">
          ${vm.updateFeedback.ok ? ICONS.check : ICONS.warning}
          <div class="update-feedback-body">${escapeHtml(vm.updateFeedback.message)}</div>
        </div>`
      : persistedErr
        ? `<div class="banner banner-danger update-feedback">
            ${ICONS.warning}
            <div class="update-feedback-body">${escapeHtml(persistedErr)}</div>
          </div>`
        : '';

    return `
      <div class="update-panel">
        ${staleBanner}
        ${runtimeLine}
        <div class="form-inline">
          <button type="button" class="btn" data-upd-check ${busy ? 'disabled' : ''}>
            ${vm.checkingUpdate ? '正在检查…' : '检查更新'}
          </button>
          <button type="button" class="btn ${stale ? '' : 'btn-primary'}" data-upd-apply-agy ${busy ? 'disabled' : ''}>
            ${vm.updatingTarget === 'agy_cortext' ? '正在更新…' : '更新 agy-cortext'}
          </button>
          <button type="button" class="btn" data-upd-apply-engram ${busy ? 'disabled' : ''}>
            ${vm.updatingTarget === 'engram' ? '正在更新…' : '更新 engram'}
          </button>
          <button type="button" class="btn ${stale ? 'btn-primary' : ''}" data-upd-restart ${busy ? 'disabled' : ''} title="Unix 原地 exec() 热重启 mcp-ui 后端；Windows 需在 Antigravity 中重连 MCP">
            ${vm.restarting ? '正在重启…' : '重启后端服务'}
          </button>
        </div>
        ${feedbackBanner}
        ${summaryRows}
      </div>
    `;
  }

  private bindEvents(presets: string[]): void {
    if (!this.container) return;

    const jumpMap: Record<string, string> = {
      p1: '#cfg-card-p1',
      auto: '#cfg-card-auto',
      p2: '#cfg-card-p2',
      external: '#cfg-card-external',
      update: '#cfg-card-update',
    };
    this.container.querySelectorAll<HTMLButtonElement>('[data-cfg-jump]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const key = (btn.dataset.cfgJump ?? '') as 'p1' | 'auto' | 'p2' | 'external' | 'update';
        const target = jumpMap[key];
        if (target) {
          this.activeNavKey = key;
          this.container?.querySelectorAll<HTMLButtonElement>('.config-nav-btn').forEach((navBtn) => {
            navBtn.classList.toggle('active', navBtn.dataset.cfgJump === key);
          });
          this.container?.querySelector(target)?.scrollIntoView({ behavior: 'smooth', block: 'start' });
        }
      });
    });

    this.container.querySelector<HTMLSelectElement>('[data-cfg-p1-backend]')?.addEventListener('change', (e) => {
      const val = (e.target as HTMLSelectElement).value;
      this.draft.phase1.backend = val === 'gateway' ? ('gateway' as Phase1Backend) : ('native' as Phase1Backend);
      this.validationError = null;
      this.render();
    });

    this.container.querySelector<HTMLSelectElement>('[data-cfg-p1-native-select]')?.addEventListener('change', (e) => {
      const val = (e.target as HTMLSelectElement).value;
      if (val === CUSTOM_SENTINEL) {
        this.draftPhase1NativeCustom = true;
      } else {
        this.draftPhase1NativeCustom = false;
        this.draft.phase1.native_model = val;
      }
      this.validationError = null;
      this.render();
      if (this.draftPhase1NativeCustom) {
        this.container?.querySelector<HTMLInputElement>('[data-cfg-p1-native-custom]')?.focus();
      }
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-p1-native-custom]')?.addEventListener('input', (e) => {
      this.draft.phase1.native_model = (e.target as HTMLInputElement).value;
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-p1-gw-url]')?.addEventListener('input', (e) => {
      this.draft.phase1.gateway_url = (e.target as HTMLInputElement).value;
      this.callbacks.onClearGatewayProbe?.();
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-p1-gw-key-env]')?.addEventListener('input', (e) => {
      this.draft.phase1.gateway_api_key_env = (e.target as HTMLInputElement).value;
      this.callbacks.onClearGatewayProbe?.();
      this.syncDirtyText();
    });

    this.container.querySelector('[data-cfg-gw-fetch]')?.addEventListener('click', () => {
      const gwUrl = this.draft.phase1.gateway_url.trim();
      const keyEnv = this.draft.phase1.gateway_api_key_env.trim();
      if (!gwUrl || (!gwUrl.startsWith('http://') && !gwUrl.startsWith('https://'))) {
        this.validationError = '网关地址必须以 http:// 或 https:// 开头。';
        this.render();
        return;
      }
      if (keyEnv && !ENV_VAR_RE.test(keyEnv)) {
        this.validationError = 'API Key 环境变量名只能包含字母、数字和下划线（请勿直接粘贴明文密钥）。';
        this.render();
        return;
      }
      this.validationError = null;
      this.draftGatewayModelCustom = false;
      // Save-Before-Probe: persist gateway connection fields first when modified so the
      // backend S1 authorization check recognizes the user-configured remote endpoint + env var.
      const serverCfg = this.lastVm?.data?.config;
      const connDirty =
        !serverCfg ||
        serverCfg.phase1.gateway_url.trim() !== gwUrl ||
        serverCfg.phase1.gateway_api_key_env.trim() !== keyEnv;
      const savePayload =
        connDirty && serverCfg
          ? {
              ...cloneConfig(serverCfg),
              phase1: {
                ...serverCfg.phase1,
                gateway_url: gwUrl,
                gateway_api_key_env: keyEnv,
              },
            }
          : undefined;
      void this.callbacks.onFetchGatewayModels(gwUrl, keyEnv, savePayload);
    });

    this.container.querySelector<HTMLSelectElement>('[data-cfg-p1-gw-model-select]')?.addEventListener('change', (e) => {
      const val = (e.target as HTMLSelectElement).value;
      if (val === CUSTOM_SENTINEL) {
        this.draftGatewayModelCustom = true;
      } else {
        this.draftGatewayModelCustom = false;
        this.draft.phase1.gateway_model = val;
      }
      this.validationError = null;
      this.render();
      if (this.draftGatewayModelCustom) {
        this.container?.querySelector<HTMLInputElement>('[data-cfg-p1-gw-model-input]')?.focus();
      }
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-p1-gw-model-input]')?.addEventListener('input', (e) => {
      this.draft.phase1.gateway_model = (e.target as HTMLInputElement).value;
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLSelectElement>('[data-cfg-p1-gw-proto]')?.addEventListener('change', (e) => {
      const val = (e.target as HTMLSelectElement).value as Phase1GatewayProtocol;
      this.draft.phase1.gateway_protocol = val;
      this.render();
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-p1-no-think]')?.addEventListener('change', (e) => {
      this.draft.phase1.disable_thinking = (e.target as HTMLInputElement).checked;
      this.render();
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-p1-concurrency]')?.addEventListener('input', (e) => {
      const num = Number((e.target as HTMLInputElement).value);
      this.draft.phase1.concurrency = Number.isFinite(num) ? Math.trunc(num) : 0;
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-p1-fallback]')?.addEventListener('change', (e) => {
      this.draft.phase1.fallback_to_native = (e.target as HTMLInputElement).checked;
      this.render();
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-enabled]')?.addEventListener('change', (e) => {
      this.draft.auto_consolidate.enabled = (e.target as HTMLInputElement).checked;
      this.validationError = null;
      this.render();
    });

    this.container
      .querySelector<HTMLInputElement>('[data-cfg-periodic-enabled]')
      ?.addEventListener('change', (e) => {
        const checked = (e.target as HTMLInputElement).checked;
        if (checked) {
          this.draft.auto_consolidate.periodic_interval_minutes =
            this.lastNonZeroPeriodicMinutes > 0 ? this.lastNonZeroPeriodicMinutes : 60;
        } else {
          const cur = this.draft.auto_consolidate.periodic_interval_minutes ?? 0;
          if (cur > 0) this.lastNonZeroPeriodicMinutes = cur;
          this.draft.auto_consolidate.periodic_interval_minutes = 0;
        }
        this.automationCopied = false;
        this.validationError = null;
        this.render();
      });

    this.container
      .querySelector<HTMLInputElement>('[data-cfg-periodic-interval]')
      ?.addEventListener('input', (e) => {
        const raw = (e.target as HTMLInputElement).value;
        const num = raw.trim() === '' ? -1 : Number(raw);
        const val = Number.isFinite(num) ? Math.trunc(num) : -1;
        this.draft.auto_consolidate.periodic_interval_minutes = val;
        if (val > 0 && val <= 10080) {
          this.lastNonZeroPeriodicMinutes = val;
        }
        this.automationCopied = false;
        this.syncDirtyText();
        this.syncPeriodicDerivedText();
      });

    this.container.querySelectorAll<HTMLButtonElement>('[data-cfg-periodic-preset]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const mins = Number(btn.dataset.cfgPeriodicPreset);
        if (Number.isInteger(mins) && mins >= 1 && mins <= 10080) {
          this.draft.auto_consolidate.periodic_interval_minutes = mins;
          this.lastNonZeroPeriodicMinutes = mins;
          this.automationCopied = false;
          this.validationError = null;
          this.render();
        }
      });
    });

    this.container
      .querySelector<HTMLInputElement>('[data-cfg-periodic-window-enabled]')
      ?.addEventListener('change', (e) => {
        this.draft.auto_consolidate.periodic_window_enabled = (e.target as HTMLInputElement).checked;
        this.automationCopied = false;
        this.validationError = null;
        this.render();
      });

    this.container
      .querySelector<HTMLInputElement>('[data-cfg-periodic-window-start]')
      ?.addEventListener('input', (e) => {
        this.draft.auto_consolidate.periodic_window_start = (e.target as HTMLInputElement).value.trim();
        this.automationCopied = false;
        this.syncDirtyText();
        this.syncPeriodicDerivedText();
      });

    this.container
      .querySelector<HTMLInputElement>('[data-cfg-periodic-window-end]')
      ?.addEventListener('input', (e) => {
        this.draft.auto_consolidate.periodic_window_end = (e.target as HTMLInputElement).value.trim();
        this.automationCopied = false;
        this.syncDirtyText();
        this.syncPeriodicDerivedText();
      });

    this.container
      .querySelectorAll<HTMLButtonElement>('[data-cfg-window-preset-start]')
      .forEach((btn) => {
        btn.addEventListener('click', () => {
          const start = btn.dataset.cfgWindowPresetStart ?? '09:00';
          const end = btn.dataset.cfgWindowPresetEnd ?? '23:00';
          this.draft.auto_consolidate.periodic_window_enabled = true;
          this.draft.auto_consolidate.periodic_window_start = start;
          this.draft.auto_consolidate.periodic_window_end = end;
          this.automationCopied = false;
          this.validationError = null;
          this.render();
        });
      });

    this.container.querySelector('[data-cfg-copy-automation]')?.addEventListener('click', () => {
      const prompt = buildNativeAutomationPrompt(
        (this.draft.auto_consolidate.periodic_interval_minutes ?? 0) > 0
          ? (this.draft.auto_consolidate.periodic_interval_minutes ?? 60)
          : this.lastNonZeroPeriodicMinutes,
        Boolean(this.draft.auto_consolidate.periodic_window_enabled),
        this.draft.auto_consolidate.periodic_window_start ?? '09:00',
        this.draft.auto_consolidate.periodic_window_end ?? '23:00',
      );
      const copyFallback = (): boolean => {
        try {
          const ta = document.createElement('textarea');
          ta.value = prompt;
          ta.setAttribute('readonly', 'true');
          ta.style.position = 'fixed';
          ta.style.opacity = '0';
          document.body.appendChild(ta);
          ta.select();
          const ok = typeof document.execCommand === 'function' && document.execCommand('copy');
          document.body.removeChild(ta);
          return ok;
        } catch {
          return false;
        }
      };
      const markCopyResult = (ok: boolean): void => {
        this.automationCopied = ok;
        if (!ok) {
          this.validationError = '当前环境不支持自动写入剪贴板，请手动选中上方口令复制。';
        } else if (this.validationError?.includes('剪贴板')) {
          this.validationError = null;
        }
        this.render();
      };
      if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
        void navigator.clipboard.writeText(prompt).then(
          () => markCopyResult(true),
          () => markCopyResult(copyFallback()),
        );
      } else {
        markCopyResult(copyFallback());
      }
    });

    this.container.querySelector<HTMLSelectElement>('[data-cfg-auto-select]')?.addEventListener('change', (e) => {
      const val = (e.target as HTMLSelectElement).value;
      if (val === CUSTOM_SENTINEL) {
        this.draftAutoCustom = true;
      } else {
        this.draftAutoCustom = false;
        this.draft.auto_consolidate.model = val;
      }
      this.validationError = null;
      this.render();
      if (this.draftAutoCustom) {
        this.container?.querySelector<HTMLInputElement>('[data-cfg-auto-custom]')?.focus();
      }
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-auto-custom]')?.addEventListener('input', (e) => {
      this.draft.auto_consolidate.model = (e.target as HTMLInputElement).value;
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLSelectElement>('[data-cfg-manual-select]')?.addEventListener('change', (e) => {
      const val = (e.target as HTMLSelectElement).value;
      if (val === CUSTOM_SENTINEL) {
        this.draftManualCustom = true;
      } else {
        this.draftManualCustom = false;
        this.draft.manual_consolidate.model = val;
      }
      this.validationError = null;
      this.render();
      if (this.draftManualCustom) {
        this.container?.querySelector<HTMLInputElement>('[data-cfg-manual-custom]')?.focus();
      }
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-manual-custom]')?.addEventListener('input', (e) => {
      this.draft.manual_consolidate.model = (e.target as HTMLInputElement).value;
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-min-sessions]')?.addEventListener('input', (e) => {
      const num = Number((e.target as HTMLInputElement).value);
      this.draft.auto_consolidate.min_sessions = Number.isFinite(num) ? Math.trunc(num) : 0;
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-max-hours]')?.addEventListener('input', (e) => {
      const num = Number((e.target as HTMLInputElement).value);
      this.draft.auto_consolidate.max_hours = Number.isFinite(num) ? Math.trunc(num) : -1;
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-cooldown]')?.addEventListener('input', (e) => {
      const num = Number((e.target as HTMLInputElement).value);
      this.draft.auto_consolidate.cooldown_minutes = Number.isFinite(num) ? Math.trunc(num) : 0;
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-min-idle]')?.addEventListener('input', (e) => {
      const raw = (e.target as HTMLInputElement).value;
      const num = raw.trim() === '' ? -1 : Number(raw);
      this.draft.auto_consolidate.min_idle_minutes = Number.isFinite(num) ? Math.trunc(num) : -1;
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-max-fail]')?.addEventListener('input', (e) => {
      const raw = (e.target as HTMLInputElement).value;
      const num = raw.trim() === '' ? 0 : Number(raw);
      this.draft.auto_consolidate.max_fail_count = Number.isFinite(num) ? Math.trunc(num) : 0;
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLSelectElement>('[data-cfg-p2-gw-model-select]')?.addEventListener('change', (e) => {
      const val = (e.target as HTMLSelectElement).value;
      if (val === CUSTOM_SENTINEL) {
        this.draftPhase2GwModelCustom = true;
      } else {
        this.draftPhase2GwModelCustom = false;
        this.draft.phase2.gateway_model = val;
        if (!this.phase2ProtoExplicit) {
          if (val === '') {
            this.draft.phase2.gateway_protocol = '';
          } else {
            const matched = this.lastVm?.gatewayProbe?.models.find((m) => m.id === val);
            if (matched?.suggested_protocol) {
              this.draft.phase2.gateway_protocol = matched.suggested_protocol;
            }
          }
        }
      }
      this.validationError = null;
      this.render();
      if (this.draftPhase2GwModelCustom) {
        this.container?.querySelector<HTMLInputElement>('[data-cfg-p2-gw-model-input]')?.focus();
      }
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-p2-gw-model-input]')?.addEventListener('input', (e) => {
      this.draft.phase2.gateway_model = (e.target as HTMLInputElement).value;
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLSelectElement>('[data-cfg-p2-gw-proto]')?.addEventListener('change', (e) => {
      const val = (e.target as HTMLSelectElement).value as Phase1GatewayProtocol | '';
      this.draft.phase2.gateway_protocol = val;
      this.phase2ProtoExplicit = true;
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-p2-no-think]')?.addEventListener('change', (e) => {
      this.draft.phase2.disable_thinking = (e.target as HTMLInputElement).checked;
      this.render();
    });

    this.container.querySelector<HTMLSelectElement>('[data-cfg-p2-effort]')?.addEventListener('change', (e) => {
      this.draft.phase2.reasoning_effort = (e.target as HTMLSelectElement).value as Phase2ReasoningEffort;
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-ext-claude-enabled]')?.addEventListener('change', (e) => {
      const ext = normalizeExternalSources(this.draft.external_sources);
      ext.claude_code.enabled = (e.target as HTMLInputElement).checked;
      this.draft.external_sources = ext;
      this.render();
    });
    this.container.querySelector<HTMLInputElement>('[data-cfg-ext-claude-roots]')?.addEventListener('input', (e) => {
      const ext = normalizeExternalSources(this.draft.external_sources);
      ext.claude_code.roots = parseRootsInput((e.target as HTMLInputElement).value);
      this.draft.external_sources = ext;
      this.syncDirtyText();
    });
    this.container.querySelector<HTMLInputElement>('[data-cfg-ext-dsh-enabled]')?.addEventListener('change', (e) => {
      const ext = normalizeExternalSources(this.draft.external_sources);
      ext.dsh.enabled = (e.target as HTMLInputElement).checked;
      this.draft.external_sources = ext;
      this.render();
    });
    this.container.querySelector<HTMLInputElement>('[data-cfg-ext-dsh-roots]')?.addEventListener('input', (e) => {
      const ext = normalizeExternalSources(this.draft.external_sources);
      ext.dsh.roots = parseRootsInput((e.target as HTMLInputElement).value);
      this.draft.external_sources = ext;
      this.syncDirtyText();
    });
    this.container.querySelector<HTMLInputElement>('[data-cfg-ext-codex-enabled]')?.addEventListener('change', (e) => {
      const ext = normalizeExternalSources(this.draft.external_sources);
      ext.codex.enabled = (e.target as HTMLInputElement).checked;
      this.draft.external_sources = ext;
      this.render();
    });
    this.container.querySelector<HTMLInputElement>('[data-cfg-ext-codex-archived]')?.addEventListener('change', (e) => {
      const ext = normalizeExternalSources(this.draft.external_sources);
      ext.codex.include_archived = (e.target as HTMLInputElement).checked;
      this.draft.external_sources = ext;
      this.render();
    });
    this.container.querySelector<HTMLInputElement>('[data-cfg-ext-codex-roots]')?.addEventListener('input', (e) => {
      const ext = normalizeExternalSources(this.draft.external_sources);
      ext.codex.roots = parseRootsInput((e.target as HTMLInputElement).value);
      this.draft.external_sources = ext;
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-update-enabled]')?.addEventListener('change', (e) => {
      this.draft.update.auto_enabled = (e.target as HTMLInputElement).checked;
      this.validationError = null;
      this.render();
    });

    this.container.querySelector<HTMLSelectElement>('[data-cfg-update-channel]')?.addEventListener('change', (e) => {
      const val = (e.target as HTMLSelectElement).value;
      this.draft.update.channel = val === 'beta' ? 'beta' : 'stable';
      this.syncDirtyText();
    });

    this.container.querySelector<HTMLInputElement>('[data-cfg-update-interval]')?.addEventListener('input', (e) => {
      const num = Number((e.target as HTMLInputElement).value);
      this.draft.update.check_interval_hours = Number.isFinite(num) ? Math.trunc(num) : 0;
      this.syncDirtyText();
    });

    this.container.querySelector('[data-upd-check]')?.addEventListener('click', () => {
      void this.callbacks.onCheckUpdate(this.draft.update.channel);
    });
    this.container.querySelector('[data-upd-apply-agy]')?.addEventListener('click', () => {
      void this.callbacks.onApplyUpdate('agy_cortext', this.draft.update.channel);
    });
    this.container.querySelector('[data-upd-apply-engram]')?.addEventListener('click', () => {
      void this.callbacks.onApplyUpdate('engram', this.draft.update.channel);
    });
    this.container.querySelector('[data-upd-restart]')?.addEventListener('click', () => {
      void this.callbacks.onRestartServer();
    });

    this.container.querySelector('[data-cfg-reset]')?.addEventListener('click', () => {
      this.draft = cloneConfig(DEFAULT_CONFIG);
      this.draftAutoCustom = !presets.includes(this.draft.auto_consolidate.model);
      this.draftManualCustom = !presets.includes(this.draft.manual_consolidate.model);
      this.draftPhase1NativeCustom = !presets.includes(this.draft.phase1.native_model);
      this.draftGatewayModelCustom = false;
      this.draftPhase2GwModelCustom = false;
      this.phase2ProtoExplicit = false;
      this.validationError = null;
      this.render();
      this.callbacks.onResetDefaults?.();
    });

    this.container.querySelector('[data-cfg-save]')?.addEventListener('click', () => {
      const isGateway = this.draft.phase1.backend === 'gateway';
      const autoModel = this.draft.auto_consolidate.model.trim() || (isGateway ? DEFAULT_CONFIG.auto_consolidate.model : '');
      const manualModel = this.draft.manual_consolidate.model.trim() || (isGateway ? DEFAULT_CONFIG.manual_consolidate.model : '');
      const p1NativeModel = this.draft.phase1.native_model.trim() || (isGateway ? DEFAULT_CONFIG.phase1.native_model : '');
      const p1GwUrl = this.draft.phase1.gateway_url.trim();
      const p1GwModel = this.draft.phase1.gateway_model.trim();
      const p1GwKeyEnv = this.draft.phase1.gateway_api_key_env.trim();
      if (!isGateway && !autoModel) {
        this.validationError = '后台自动整理模型不能为空。';
        this.render();
        return;
      }
      if (!manualModel) {
        this.validationError = '手动整理 Phase 2 模型不能为空。';
        this.render();
        return;
      }
      if (!isGateway && !p1NativeModel) {
        this.validationError = 'Phase 1 原生模型不能为空。';
        this.render();
        return;
      }
      if (this.draft.phase1.backend === 'gateway') {
        if (!p1GwUrl || (!p1GwUrl.startsWith('http://') && !p1GwUrl.startsWith('https://'))) {
          this.validationError = '网关模式下，网关地址必须以 http:// 或 https:// 开头。';
          this.render();
          return;
        }
        if (!p1GwModel) {
          this.validationError = '网关模式下请先点击「连接并获取模型」并选择要使用的精确模型 ID。';
          this.render();
          return;
        }
      }
      if (p1GwKeyEnv && !ENV_VAR_RE.test(p1GwKeyEnv)) {
        this.validationError = 'API Key 环境变量名只能包含字母、数字和下划线（请勿粘贴明文密钥）。';
        this.render();
        return;
      }
      if (!Number.isInteger(this.draft.phase1.concurrency) || this.draft.phase1.concurrency < 1 || this.draft.phase1.concurrency > 8) {
        this.validationError = '并发提取数必须为 1 到 8 之间的整数。';
        this.render();
        return;
      }
      if (!Number.isInteger(this.draft.auto_consolidate.min_sessions) || this.draft.auto_consolidate.min_sessions < 1) {
        this.validationError = '触发积压会话条数必须为不小于 1 的整数。';
        this.render();
        return;
      }
      if (!Number.isInteger(this.draft.auto_consolidate.max_hours) || this.draft.auto_consolidate.max_hours < 0) {
        this.validationError = '最大整理间隔必须为不小于 0 的整数。';
        this.render();
        return;
      }
      if (
        !Number.isInteger(this.draft.auto_consolidate.cooldown_minutes) ||
        this.draft.auto_consolidate.cooldown_minutes < 1 ||
        this.draft.auto_consolidate.cooldown_minutes > 10080
      ) {
        this.validationError = '自动整理冷却时间必须为 1 到 10080 之间的整数。';
        this.render();
        return;
      }
      const minIdleMinutes = this.draft.auto_consolidate.min_idle_minutes ?? 10;
      if (!Number.isInteger(minIdleMinutes) || minIdleMinutes < 0 || minIdleMinutes > 10080) {
        this.validationError = '会话最小空闲时长必须为 0 到 10080 之间的整数。';
        this.render();
        return;
      }
      const maxFailCount = this.draft.auto_consolidate.max_fail_count ?? 3;
      if (!Number.isInteger(maxFailCount) || maxFailCount < 1 || maxFailCount > 100) {
        this.validationError = '异常对话最多重试次数必须为 1 到 100 之间的整数。';
        this.render();
        return;
      }
      const periodicMinutes = this.draft.auto_consolidate.periodic_interval_minutes ?? 0;
      if (!Number.isInteger(periodicMinutes) || periodicMinutes < 0 || periodicMinutes > 10080) {
        this.validationError = '定时同步间隔必须为 0 到 10080 之间的整数（0 表示关闭）。';
        this.render();
        return;
      }
      const periodicEnabled = periodicMinutes > 0;
      const periodicWindowEnabled = Boolean(this.draft.auto_consolidate.periodic_window_enabled);
      const rawStart = (this.draft.auto_consolidate.periodic_window_start ?? '09:00').trim();
      const rawEnd = (this.draft.auto_consolidate.periodic_window_end ?? '23:00').trim();
      const savedStart = this.lastVm?.data?.config.auto_consolidate.periodic_window_start?.trim() ?? '09:00';
      const savedEnd = this.lastVm?.data?.config.auto_consolidate.periodic_window_end?.trim() ?? '23:00';
      let periodicWindowStart = rawStart;
      let periodicWindowEnd = rawEnd;
      if (periodicEnabled && periodicWindowEnabled) {
        if (!HHMM_RE.test(periodicWindowStart) || !HHMM_RE.test(periodicWindowEnd)) {
          this.validationError = '定时同步时间段必须是有效的 24 小时格式（HH:MM，如 09:00 至 23:00）。';
          this.render();
          return;
        }
        if (periodicWindowStart === periodicWindowEnd) {
          this.validationError =
            '定时同步的开始时间与结束时间不能相同；如需全天候同步请关闭「限定运行时间段」。';
          this.render();
          return;
        }
      } else {
        // When the time inputs are hidden (periodic sync or time-window restriction is off),
        // normalize any blank/partial draft value back to a valid HH:MM string instead of
        // trapping the user with an uneditable validation error.
        if (!HHMM_RE.test(periodicWindowStart)) {
          periodicWindowStart = HHMM_RE.test(savedStart) ? savedStart : '09:00';
        }
        if (!HHMM_RE.test(periodicWindowEnd)) {
          periodicWindowEnd = HHMM_RE.test(savedEnd) ? savedEnd : '23:00';
        }
      }
      if (!Number.isInteger(this.draft.update.check_interval_hours) || this.draft.update.check_interval_hours < 1) {
        this.validationError = '后台检查间隔必须为不小于 1 的整数。';
        this.render();
        return;
      }
      this.validationError = null;
      void this.callbacks.onSave({
        auto_consolidate: {
          enabled: this.draft.auto_consolidate.enabled,
          model: autoModel,
          min_sessions: this.draft.auto_consolidate.min_sessions,
          max_hours: this.draft.auto_consolidate.max_hours,
          cooldown_minutes: this.draft.auto_consolidate.cooldown_minutes,
          min_idle_minutes: minIdleMinutes,
          max_fail_count: maxFailCount,
          periodic_interval_minutes: periodicMinutes,
          periodic_window_enabled: periodicWindowEnabled,
          periodic_window_start: periodicWindowStart,
          periodic_window_end: periodicWindowEnd,
        },
        manual_consolidate: {
          model: manualModel,
        },
        phase1: {
          backend: this.draft.phase1.backend,
          native_model: p1NativeModel,
          gateway_url: p1GwUrl || DEFAULT_CONFIG.phase1.gateway_url,
          gateway_model: p1GwModel,
          gateway_protocol: this.draft.phase1.gateway_protocol,
          gateway_api_key_env: p1GwKeyEnv,
          disable_thinking: this.draft.phase1.disable_thinking,
          concurrency: this.draft.phase1.concurrency,
          fallback_to_native: this.draft.phase1.fallback_to_native,
        },
        phase2: {
          gateway_model: this.draft.phase2.gateway_model.trim(),
          gateway_protocol: this.draft.phase2.gateway_protocol ?? '',
          disable_thinking: this.draft.phase2.disable_thinking,
          reasoning_effort: this.draft.phase2.reasoning_effort,
        },
        update: {
          auto_enabled: this.draft.update.auto_enabled,
          channel: this.draft.update.channel,
          check_interval_hours: this.draft.update.check_interval_hours,
        },
        external_sources: normalizeExternalSources(this.draft.external_sources),
      });
    });
  }

  private syncDirtyText(): void {
    const serverCfg = this.lastVm?.data?.config;
    const dockEl = this.container?.querySelector<HTMLElement>('[data-cfg-dock]');
    const dirtySpan = this.container?.querySelector<HTMLSpanElement>('[data-cfg-dirty-text]');
    if (serverCfg && dirtySpan) {
      const dirty = !configsEqual(this.draft, serverCfg);
      dirtySpan.textContent = dirty ? '存在未保存的更改' : '已与磁盘配置同步';
      dockEl?.classList.toggle('is-dirty', dirty);
    }
    const p1El = this.container?.querySelector<HTMLSpanElement>('[data-cfg-auto-p1-model]');
    const p2El = this.container?.querySelector<HTMLSpanElement>('[data-cfg-auto-p2-model]');
    const p2FollowEl = this.container?.querySelector<HTMLSpanElement>('[data-cfg-auto-p2-follow]');
    const p1Id = this.draft.phase1.gateway_model.trim();
    const p2Id = this.draft.phase2.gateway_model.trim();
    if (p1El) p1El.textContent = p1Id || '未选择';
    if (p2El) p2El.textContent = p2Id || p1Id || '未选择';
    if (p2FollowEl) p2FollowEl.textContent = p2Id ? '' : '（跟随第一步）';
  }

  private syncPeriodicDerivedText(): void {
    const mins = this.draft.auto_consolidate.periodic_interval_minutes ?? 0;
    const effectiveMins = mins > 0 ? mins : this.lastNonZeroPeriodicMinutes;
    const winEnabled = Boolean(this.draft.auto_consolidate.periodic_window_enabled);
    const winStart = this.draft.auto_consolidate.periodic_window_start ?? '09:00';
    const winEnd = this.draft.auto_consolidate.periodic_window_end ?? '23:00';

    const badgeEl = this.container?.querySelector<HTMLElement>('[data-cfg-periodic-badge]');
    if (badgeEl) {
      badgeEl.textContent = !this.draft.auto_consolidate.enabled
        ? '总开关已暂停'
        : mins === 0
          ? '未开启'
          : mins > 0
            ? `每 ${formatIntervalLabel(mins)}${winEnabled ? ` · ${winStart || '--:--'}–${winEnd || '--:--'}` : ' · 全天候'}`
            : '间隔待填写';
    }

    const bannerSpan = this.container?.querySelector<HTMLElement>('[data-cfg-periodic-status-text]');
    if (bannerSpan) {
      const serverCfg = this.lastVm?.data?.config;
      const dirty = serverCfg ? !configsEqual(this.draft, serverCfg) : true;
      const periodicStatus = this.lastVm?.data?.periodic_sync ?? null;
      const windowDesc = winEnabled
        ? `（仅在 ${winStart || '--:--'}–${winEnd || '--:--'} 运行${
            periodicStatus && !dirty
              ? periodicStatus.in_window_now
                ? '，当前在时段内'
                : '，当前不在时段内'
              : ''
          }）`
        : '（全天候）';
      const lastTriggerDesc = periodicStatus?.last_periodic_trigger_at
        ? ` 上次定时同步：${formatLocalTime(periodicStatus.last_periodic_trigger_at, true)}。`
        : '';
      bannerSpan.textContent = `网关后台定时已就绪：每 ${formatIntervalLabel(effectiveMins)} 自动扫描闲置对话与外部会话${windowDesc}。${lastTriggerDesc}`;
    }

    const promptEl = this.container?.querySelector<HTMLElement>('[data-cfg-automation-prompt]');
    if (promptEl) {
      promptEl.textContent = buildNativeAutomationPrompt(
        effectiveMins,
        winEnabled,
        winStart,
        winEnd,
      );
    }
  }
}

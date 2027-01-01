import { describe, expect, it, vi } from 'vitest';
import {
  ImportTabView,
  type ImportFilterState,
  type ImportTabCallbacks,
  type ImportViewModel,
} from '../tabs/import';
import type { ExternalScanReport, ExternalSessionItem, OpsStatus } from '../types';

function makeCallbacks(): ImportTabCallbacks {
  return {
    onFilterChange: vi.fn(),
    onQueryInput: vi.fn(),
    onPageChange: vi.fn(),
    onToggleSelect: vi.fn(),
    onToggleSelectAll: vi.fn(),
    onClearSelection: vi.fn(),
    onPreviewSession: vi.fn(),
    onImportSelected: vi.fn(),
    onImportBatch: vi.fn(),
    onReleaseLease: vi.fn(),
    onOpenConfigExternal: vi.fn(),
  };
}

function makeFilter(): ImportFilterState {
  return {
    source: '',
    days: 30,
    status_filter: 'pending',
    target_repo: '',
    query: '',
    include_archived: false,
    batch_limit: 20,
    limit: 50,
    offset: 0,
  };
}

function makeOps(overrides?: Partial<OpsStatus>): OpsStatus {
  return {
    active_lease: null,
    last_run: null,
    failed_sessions: [],
    backlog_global: 0,
    phase1_backend: 'gateway',
    phase2_model: 'gpt-test',
    gateway_url: 'http://127.0.0.1:8241',
    ad_hoc_notes_count: 0,
    ...(overrides ?? {}),
  };
}

function makeItem(
  id: string,
  importStatus: string,
  activeLock = false,
): ExternalSessionItem {
  return {
    conversation_id: id,
    source_kind: 'claude_code',
    source_label: 'Claude Code',
    source_id: id,
    source_path: `/tmp/${id}.jsonl`,
    title: `Session ${id}`,
    cwd: '/ws/demo',
    repo_id: 'demo__12345678',
    git_branch: 'main',
    created_at: '2026-12-28T00:00:00Z',
    updated_at: '2026-12-29T00:00:00Z',
    mtime: 1735430400,
    size_bytes: 2048,
    import_status: importStatus,
    fail_count: 0,
    last_error: null,
    active_lock: activeLock,
  };
}

function makeReport(items: ExternalSessionItem[]): ExternalScanReport {
  return {
    sources: [],
    repos: ['demo__12345678'],
    total_matched: items.length,
    limit: 50,
    offset: 0,
    items,
  };
}

function makeVm(overrides?: Partial<ImportViewModel>): ImportViewModel {
  return {
    report: makeReport([]),
    ops: makeOps(),
    loading: false,
    error: null,
    triggeringImport: false,
    awaitingLeaseStart: false,
    releasingLease: false,
    filter: makeFilter(),
    selectedIds: new Set<string>(),
    ...(overrides ?? {}),
  };
}

describe('ImportTabView state, lock, native-mode, and active-lease guards', () => {
  it('renders loading, empty, and XSS-escaped error states', () => {
    const container = document.createElement('div');
    const view = new ImportTabView(makeCallbacks());

    view.mount(container, makeVm({ report: null, loading: true }));
    expect(container.textContent).toContain('正在快扫 Claude Code / DSH / Codex 会话');

    view.update(makeVm({ report: makeReport([]), loading: false }));
    expect(container.textContent).toContain('当前筛选条件下没有匹配的外部会话');

    view.update(makeVm({ error: '<img src=x onerror=alert(1)> scan error' }));
    expect(container.querySelector('.banner-danger')).not.toBeNull();
    expect(container.querySelector('img')).toBeNull();
    expect(container.textContent).toContain('<img src=x onerror=alert(1)> scan error');
  });

  it('enforces isSelectable lock and status guards on row checkboxes', () => {
    const items = [
      makeItem('s-new', 'new', false),
      makeItem('s-updated', 'updated', false),
      makeItem('s-recent', 'too_recent', false),
      makeItem('s-failed', 'failed', false),
      makeItem('s-locked', 'new', true),
      makeItem('s-imported', 'imported', false),
      makeItem('s-forgotten', 'forgotten', false),
      makeItem('s-active', 'active', false),
      makeItem('s-failed-max', 'failed_max', false),
      makeItem('s-cooldown', 'cooldown', false),
    ];
    const container = document.createElement('div');
    const view = new ImportTabView(makeCallbacks());
    view.mount(container, makeVm({ report: makeReport(items) }));

    const isDisabled = (id: string) =>
      container.querySelector<HTMLInputElement>(`[data-imp-check="${id}"]`)!.disabled;

    expect(isDisabled('s-new')).toBe(false);
    expect(isDisabled('s-updated')).toBe(false);
    expect(isDisabled('s-recent')).toBe(false);
    expect(isDisabled('s-failed')).toBe(false);

    // Locked or terminal/cooldown statuses MUST be disabled
    expect(isDisabled('s-locked')).toBe(true);
    expect(isDisabled('s-imported')).toBe(true);
    expect(isDisabled('s-forgotten')).toBe(true);
    expect(isDisabled('s-active')).toBe(true);
    expect(isDisabled('s-failed-max')).toBe(true);
    expect(isDisabled('s-cooldown')).toBe(true);
  });

  it('disables import buttons in native mode and shows guidance banner', () => {
    const container = document.createElement('div');
    const view = new ImportTabView(makeCallbacks());
    view.mount(
      container,
      makeVm({
        report: makeReport([makeItem('s-1', 'new')]),
        ops: makeOps({ phase1_backend: 'native' }),
        selectedIds: new Set(['s-1']),
      }),
    );

    expect(container.querySelector('.banner-warning')?.textContent).toContain('native');
    expect(container.querySelector<HTMLButtonElement>('[data-imp-run-selected]')!.disabled).toBe(true);
    expect(container.querySelector<HTMLButtonElement>('[data-imp-run-batch]')!.disabled).toBe(true);
  });

  it('disables import buttons while an active workspace lease is held and enables them when gateway is idle', () => {
    const container = document.createElement('div');
    const cbs = makeCallbacks();
    const view = new ImportTabView(cbs);

    // Active lease blocks both selected and batch import buttons
    view.mount(
      container,
      makeVm({
        report: makeReport([makeItem('s-1', 'new')]),
        ops: makeOps({
          phase1_backend: 'gateway',
          active_lease: {
            run_id: 'run-20261230-abc',
            repo_id: 'global',
            status: 'phase1',
            started_at: '2026-12-30T00:00:00Z',
            lease_expires_at: '2026-12-30T00:30:00Z',
          },
        }),
        selectedIds: new Set(['s-1']),
      }),
    );

    expect(container.querySelector('.banner-info')?.textContent).toContain('run-20261230-abc');
    expect(container.querySelector<HTMLButtonElement>('[data-imp-run-selected]')!.disabled).toBe(true);
    expect(container.querySelector<HTMLButtonElement>('[data-imp-run-batch]')!.disabled).toBe(true);

    // Release lease action wires through cleanly
    container.querySelector<HTMLButtonElement>('[data-imp-release-lease]')!.click();
    expect(cbs.onReleaseLease).toHaveBeenCalledWith('run-20261230-abc');

    // Once lease is cleared in gateway mode, buttons enable and dispatch callbacks
    view.update(
      makeVm({
        report: makeReport([makeItem('s-1', 'new')]),
        ops: makeOps({ phase1_backend: 'gateway', active_lease: null }),
        selectedIds: new Set(['s-1']),
      }),
    );
    const selBtn = container.querySelector<HTMLButtonElement>('[data-imp-run-selected]')!;
    const batchBtn = container.querySelector<HTMLButtonElement>('[data-imp-run-batch]')!;
    expect(selBtn.disabled).toBe(false);
    expect(batchBtn.disabled).toBe(false);

    selBtn.click();
    batchBtn.click();
    expect(cbs.onImportSelected).toHaveBeenCalledWith(['s-1']);
    expect(cbs.onImportBatch).toHaveBeenCalledTimes(1);
  });
});

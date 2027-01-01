import { describe, expect, it, vi } from 'vitest';
import {
  HandbooksTabView,
  type HandbooksTabCallbacks,
  type HandbooksViewModel,
} from '../tabs/handbooks';
import type { HandbooksResponse, HandbookSummaryDoc } from '../types';

function makeCallbacks(): HandbooksTabCallbacks {
  return {
    onSelectScope: vi.fn(),
    onPreviewRollout: vi.fn(),
    onDeleteRollout: vi.fn(),
    onAddNote: vi.fn().mockResolvedValue(undefined),
    onDeleteNote: vi.fn().mockResolvedValue(undefined),
    onResetScope: vi.fn(),
  };
}

function makeHandbooksData(summaryOverrides?: Partial<HandbookSummaryDoc>): HandbooksResponse {
  return {
    selected_scope: 'global',
    scopes: [{ scope: 'global', label: 'Global 全局', has_summary: true, rollout_count: 1 }],
    memory_summary: {
      rel_path: 'global/memory_summary.md',
      exists: true,
      content: 'v1\n\n## User Profile\nDev\n',
      chars: 25,
      max_chars: 3500,
      bytes: 25,
      est_tokens: 10,
      max_tokens: 1000,
      over_budget: false,
      valid_v1: true,
      usage_count: 2,
      last_usage: '2026-12-30T10:00:00Z',
      ...(summaryOverrides ?? {}),
    },
    rollouts: [],
    ad_hoc_notes: [],
    baseline: null,
    runs: [],
  };
}

describe('HandbooksTabView state guards and 10 KB / budget badges', () => {
  it('renders loading, empty, and XSS-escaped error state guards', () => {
    const container = document.createElement('div');
    const view = new HandbooksTabView(makeCallbacks());

    view.mount(container, { data: null, loading: true, error: null });
    expect(container.textContent).toContain('正在读取双层手册');

    view.update({ data: null, loading: false, error: null });
    expect(container.textContent).toContain('暂无手册数据');

    view.update({ data: null, loading: false, error: '<script>alert(1)</script> load failed' });
    expect(container.querySelector('.banner-danger')).not.toBeNull();
    expect(container.querySelector('script')).toBeNull();
    expect(container.textContent).toContain('<script>alert(1)</script> load failed');
  });

  it('displays distinct 10 KB and token over-budget badges and meter tones', () => {
    const container = document.createElement('div');
    const view = new HandbooksTabView(makeCallbacks());

    // 1. Within budget
    const vmOk: HandbooksViewModel = {
      data: makeHandbooksData({ bytes: 2_000, est_tokens: 200, max_tokens: 1000, over_budget: false }),
      loading: false,
      error: null,
    };
    view.mount(container, vmOk);
    expect(container.querySelector('.tag-crimson')).toBeNull();
    expect(container.querySelector('.meter-fill')?.classList.contains('ok')).toBe(true);

    // 2. Bytes >= 10,000 only
    view.update({
      data: makeHandbooksData({ bytes: 10_000, est_tokens: 500, max_tokens: 1000, over_budget: false }),
      loading: false,
      error: null,
    });
    expect(container.querySelector('.tag-crimson')?.textContent).toContain('超出 10 KB 限制');
    expect(container.querySelector('.meter-fill')?.classList.contains('danger')).toBe(true);

    // 3. Both Token over_budget and >= 10 KB
    view.update({
      data: makeHandbooksData({ bytes: 10_500, est_tokens: 1200, max_tokens: 1000, over_budget: true }),
      loading: false,
      error: null,
    });
    expect(container.querySelector('.tag-crimson')?.textContent).toContain('超出 Token 与 10 KB 限制');

    // 4. Token over_budget only (bytes < 10 KB)
    view.update({
      data: makeHandbooksData({ bytes: 4_000, est_tokens: 1200, max_tokens: 1000, over_budget: true }),
      loading: false,
      error: null,
    });
    expect(container.querySelector('.tag-crimson')?.textContent).toContain('超出 Token 预算');

    // 5. Missing summary does not trigger 10 KB warning even if bytes were set
    view.update({
      data: makeHandbooksData({ exists: false, bytes: 0, over_budget: false, valid_v1: false }),
      loading: false,
      error: null,
    });
    expect(container.querySelector('.tag-crimson')).toBeNull();
    expect(container.textContent).toContain('尚未建立');
  });

  it('guards against adding empty ad-hoc notes', () => {
    const container = document.createElement('div');
    const cbs = makeCallbacks();
    const view = new HandbooksTabView(cbs);
    view.mount(container, { data: makeHandbooksData(), loading: false, error: null });

    container.querySelector<HTMLButtonElement>('[data-hb-section="notes"]')!.click();
    const contentEl = container.querySelector<HTMLTextAreaElement>('[data-note-content]')!;
    contentEl.value = '   ';
    container.querySelector<HTMLButtonElement>('[data-note-add]')!.click();

    expect(cbs.onAddNote).not.toHaveBeenCalled();
    expect(container.querySelector('.note-banner')?.textContent).toContain('笔记内容不能为空');
  });
});

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MemoryApiBridge, type BridgeHandlers } from '../api';
import type { OverviewData } from '../types';

function makeOverview(): OverviewData {
  return {
    active_memories: 3,
    deleted_memories: 0,
    important_memories: 1,
    total_exact_recalls: 5,
    total_search_hits: 2,
    projects: [],
    types: [],
    top_recalled: [],
    summaries: [],
    backlog_sessions: 0,
    auto_consolidate_enabled: true,
    auto_model: 'Gemini Helium (Low)',
    manual_model: 'Gemini Helium (Medium)',
    last_consolidation: null,
  };
}

function dispatchMessage(
  data: unknown,
  opts: { source: unknown; origin?: string },
): void {
  const evt = new MessageEvent('message', {
    data,
    origin: opts.origin ?? 'https://host.example',
  });
  Object.defineProperty(evt, 'source', { value: opts.source, configurable: true });
  window.dispatchEvent(evt);
}

describe('MemoryApiBridge', () => {
  const originalParentDescriptor = Object.getOwnPropertyDescriptor(window, 'parent');
  let parentPostMessage: ReturnType<typeof vi.fn>;
  let fakeParent: { postMessage: ReturnType<typeof vi.fn> };

  beforeEach(() => {
    vi.useFakeTimers();
    parentPostMessage = vi.fn();
    fakeParent = { postMessage: parentPostMessage };
    Object.defineProperty(window, 'parent', {
      configurable: true,
      value: fakeParent,
    });
    document.documentElement.removeAttribute('data-theme');
    document.documentElement.style.cssText = '';
  });

  afterEach(() => {
    vi.useRealTimers();
    if (originalParentDescriptor) {
      Object.defineProperty(window, 'parent', originalParentDescriptor);
    }
  });

  function makeHandlers(): BridgeHandlers {
    return {
      onToolInput: vi.fn(),
      onInitialOverview: vi.fn(),
      onFallbackLoad: vi.fn(),
      onConnectError: vi.fn(),
    };
  }

  it('pins trustedHostOrigin on ui/initialize, rejects wrong source and foreign origins, and targets pinned origin', async () => {
    const bridge = new MemoryApiBridge();
    const handlers = makeHandlers();

    const connectPromise = bridge.connect(handlers);

    // Outgoing ui/initialize uses '*' before host origin is pinned
    expect(parentPostMessage).toHaveBeenCalledTimes(1);
    const [initReq, initTargetOrigin] = parentPostMessage.mock.calls[0] as [
      { id: number; method: string },
      string,
    ];
    expect(initReq.method).toBe('ui/initialize');
    expect(initTargetOrigin).toBe('*');

    // Message from a non-parent source MUST be ignored
    dispatchMessage(
      { jsonrpc: '2.0', id: initReq.id, result: { hostContext: { theme: 'light' } } },
      { source: { other: true }, origin: 'https://spoof.example' },
    );
    expect(bridge.isConnected()).toBe(false);

    // Valid ui/initialize response from window.parent pins trustedHostOrigin
    dispatchMessage(
      { jsonrpc: '2.0', id: initReq.id, result: { hostContext: { theme: 'dark' } } },
      { source: fakeParent, origin: 'https://host.example' },
    );

    await connectPromise;
    expect(bridge.isConnected()).toBe(true);
    expect(document.documentElement.getAttribute('data-theme')).toBe('dark');

    // Subsequent ui/notifications/initialized MUST target the pinned origin, not '*'
    expect(parentPostMessage).toHaveBeenCalledTimes(2);
    expect(parentPostMessage.mock.calls[1]).toEqual([
      { jsonrpc: '2.0', method: 'ui/notifications/initialized', params: {} },
      'https://host.example',
    ]);

    // Trigger an outgoing RPC and ensure foreign-origin reply is ignored while trusted origin resolves
    const overviewPromise = bridge.getOverview();
    const [callReq, callTargetOrigin] = parentPostMessage.mock.calls[2] as [
      { id: number; method: string },
      string,
    ];
    expect(callReq.method).toBe('tools/call');
    expect(callTargetOrigin).toBe('https://host.example');

    // Foreign origin even with event.source === window.parent MUST be dropped
    dispatchMessage(
      {
        jsonrpc: '2.0',
        id: callReq.id,
        result: { structuredContent: { ...makeOverview(), active_memories: 999 } },
      },
      { source: fakeParent, origin: 'https://evil.example' },
    );

    // Foreign-origin notification MUST NOT mutate theme
    dispatchMessage(
      {
        jsonrpc: '2.0',
        method: 'ui/notifications/host-context-changed',
        params: { theme: 'light' },
      },
      { source: fakeParent, origin: 'https://evil.example' },
    );
    expect(document.documentElement.getAttribute('data-theme')).toBe('dark');

    // Trusted origin resolves RPC cleanly
    const expected = makeOverview();
    dispatchMessage(
      {
        jsonrpc: '2.0',
        id: callReq.id,
        result: { structuredContent: expected },
      },
      { source: fakeParent, origin: 'https://host.example' },
    );
    await expect(overviewPromise).resolves.toEqual(expected);
  });

  it('sanitizes --* CSS host variables and blocks non-custom keys or unsafe values', async () => {
    const bridge = new MemoryApiBridge();
    const handlers = makeHandlers();
    const connectPromise = bridge.connect(handlers);

    const [initReq] = parentPostMessage.mock.calls[0] as [{ id: number }];
    dispatchMessage(
      {
        jsonrpc: '2.0',
        id: initReq.id,
        result: {
          hostContext: {
            theme: 'light',
            styles: {
              variables: {
                '--color-accent': ' #2563eb ',
                '--bg-panel': 'rgb(20, 20, 20)',
                color: 'red',
                background: '#000',
                '--evil-url': 'url(https://attacker.test/exfil.png)',
                '--evil-url-upper': 'URL(data:image/svg+xml,xxx)',
                '--evil-expr': 'expression(alert(1))',
                '--evil-semi': '#fff; background: red',
                '--empty': '   ',
              },
            },
          },
        },
      },
      { source: fakeParent, origin: 'https://host.example' },
    );
    await connectPromise;

    const style = document.documentElement.style;
    expect(style.getPropertyValue('--color-accent')).toBe('#2563eb');
    expect(style.getPropertyValue('--bg-panel')).toBe('rgb(20, 20, 20)');
    expect(style.getPropertyValue('color')).toBe('');
    expect(style.getPropertyValue('background')).toBe('');
    expect(style.getPropertyValue('--evil-url')).toBe('');
    expect(style.getPropertyValue('--evil-url-upper')).toBe('');
    expect(style.getPropertyValue('--evil-expr')).toBe('');
    expect(style.getPropertyValue('--evil-semi')).toBe('');
    expect(style.getPropertyValue('--empty')).toBe('');

    // Host context update notification also sanitizes CSS vars and ignores invalid themes
    dispatchMessage(
      {
        jsonrpc: '2.0',
        method: 'ui/notifications/host-context-changed',
        params: {
          theme: 'invalid-theme',
          styles: {
            variables: {
              '--color-accent': '#10b981',
              '--bad-inject': '12px; color: red',
            },
          },
        },
      },
      { source: fakeParent, origin: 'https://host.example' },
    );
    expect(document.documentElement.getAttribute('data-theme')).toBe('light');
    expect(style.getPropertyValue('--color-accent')).toBe('#10b981');
    expect(style.getPropertyValue('--bad-inject')).toBe('');
  });

  it('rejects pending RPC requests on timeout and propagates JSON-RPC / tool errors', async () => {
    const bridge = new MemoryApiBridge();
    const handlers = makeHandlers();
    const connectPromise = bridge.connect(handlers);
    const [initReq] = parentPostMessage.mock.calls[0] as [{ id: number }];
    dispatchMessage(
      { jsonrpc: '2.0', id: initReq.id, result: {} },
      { source: fakeParent, origin: 'https://host.example' },
    );
    await connectPromise;

    // 1. Timeout rejection
    const timedOut = bridge.getOverview();
    const timeoutCheck = expect(timedOut).rejects.toThrow('MCP 请求超时 (tools/call)');
    await vi.advanceTimersByTimeAsync(60_000);
    await timeoutCheck;

    // 2. JSON-RPC error object propagation
    const rpcErrPromise = bridge.getConfig();
    const [rpcReq] = parentPostMessage.mock.calls[parentPostMessage.mock.calls.length - 1] as [
      { id: number },
    ];
    dispatchMessage(
      { jsonrpc: '2.0', id: rpcReq.id, error: { code: -32001, message: 'WorkspaceBusy' } },
      { source: fakeParent, origin: 'https://host.example' },
    );
    await expect(rpcErrPromise).rejects.toThrow('WorkspaceBusy');

    // 3. Tool-level isError propagation
    const toolErrPromise = bridge.getOpsStatus();
    const [toolReq] = parentPostMessage.mock.calls[parentPostMessage.mock.calls.length - 1] as [
      { id: number },
    ];
    dispatchMessage(
      {
        jsonrpc: '2.0',
        id: toolReq.id,
        result: {
          isError: true,
          content: [{ type: 'text', text: 'database locked' }],
        },
      },
      { source: fakeParent, origin: 'https://host.example' },
    );
    await expect(toolErrPromise).rejects.toThrow('database locked');
  });

  it('responds to host ping and returns -32601 for unknown host requests', async () => {
    const bridge = new MemoryApiBridge();
    const handlers = makeHandlers();
    const connectPromise = bridge.connect(handlers);
    const [initReq] = parentPostMessage.mock.calls[0] as [{ id: number }];
    dispatchMessage(
      { jsonrpc: '2.0', id: initReq.id, result: {} },
      { source: fakeParent, origin: 'https://host.example' },
    );
    await connectPromise;

    dispatchMessage(
      { jsonrpc: '2.0', id: 'p-1', method: 'ping' },
      { source: fakeParent, origin: 'https://host.example' },
    );
    expect(parentPostMessage).toHaveBeenLastCalledWith(
      { jsonrpc: '2.0', id: 'p-1', result: {} },
      'https://host.example',
    );

    dispatchMessage(
      { jsonrpc: '2.0', id: 'u-2', method: 'unknown/op' },
      { source: fakeParent, origin: 'https://host.example' },
    );
    expect(parentPostMessage).toHaveBeenLastCalledWith(
      {
        jsonrpc: '2.0',
        id: 'u-2',
        error: { code: -32601, message: 'Method not found: unknown/op' },
      },
      'https://host.example',
    );
  });
});

import { describe, expect, it, vi } from 'vitest';
import { ConfigTabView, type ConfigTabCallbacks, type ConfigViewModel } from '../tabs/config';
import { DEFAULT_CONFIG, type ConfigData, type ConfigResponse } from '../types';

function makeServerConfig(overrides?: Partial<ConfigData['phase1']>): ConfigResponse {
  const cfg: ConfigData = {
    auto_consolidate: { ...DEFAULT_CONFIG.auto_consolidate, cooldown_minutes: 90 },
    manual_consolidate: { ...DEFAULT_CONFIG.manual_consolidate },
    phase1: {
      ...DEFAULT_CONFIG.phase1,
      backend: 'gateway',
      gateway_url: 'http://127.0.0.1:8241',
      gateway_api_key_env: '',
      ...(overrides ?? {}),
    },
    phase2: { ...DEFAULT_CONFIG.phase2 },
    update: { ...DEFAULT_CONFIG.update },
    external_sources: {
      claude_code: { enabled: false, roots: [] },
      dsh: { enabled: false, roots: [] },
      codex: { enabled: false, roots: [], include_archived: false },
    },
  };
  return {
    config: cfg,
    effective: cfg,
    env_overrides: {},
    config_path: '/tmp/.agy-cortext/config.json',
    model_presets: ['Gemini Helium (Low)', 'Gemini Helium (Medium)'],
  };
}

function makeViewModel(data: ConfigResponse): ConfigViewModel {
  return {
    data,
    loading: false,
    saving: false,
    error: null,
    gatewayProbe: null,
    fetchingGatewayModels: false,
    updateCheck: null,
    updateFeedback: null,
    checkingUpdate: false,
    updatingTarget: null,
    restarting: false,
  };
}

function makeCallbacks(): {
  callbacks: ConfigTabCallbacks;
  onFetchGatewayModels: ReturnType<typeof vi.fn>;
} {
  const onFetchGatewayModels = vi.fn().mockResolvedValue(undefined);
  const callbacks: ConfigTabCallbacks = {
    onSave: vi.fn().mockResolvedValue(undefined),
    onFetchGatewayModels,
    onClearGatewayProbe: vi.fn(),
    onCheckUpdate: vi.fn().mockResolvedValue(undefined),
    onApplyUpdate: vi.fn().mockResolvedValue(undefined),
    onRestartServer: vi.fn().mockResolvedValue(undefined),
  };
  return { callbacks, onFetchGatewayModels };
}

describe('ConfigTabView Save-Before-Probe UX & validation', () => {
  it('omits saveBeforeProbe when gateway_url and gateway_api_key_env are clean', () => {
    const container = document.createElement('div');
    const { callbacks, onFetchGatewayModels } = makeCallbacks();
    const view = new ConfigTabView(callbacks);
    view.mount(
      container,
      makeViewModel(
        makeServerConfig({
          gateway_url: 'https://gw.example.com',
          gateway_api_key_env: 'MY_GW_KEY',
        }),
      ),
    );

    const btn = container.querySelector<HTMLButtonElement>('[data-cfg-gw-fetch]');
    expect(btn).not.toBeNull();
    btn!.click();

    expect(onFetchGatewayModels).toHaveBeenCalledTimes(1);
    expect(onFetchGatewayModels).toHaveBeenCalledWith(
      'https://gw.example.com',
      'MY_GW_KEY',
      undefined,
    );
  });

  it('passes saveBeforeProbe when gateway_url is dirty while preserving unrelated server config', () => {
    const container = document.createElement('div');
    const { callbacks, onFetchGatewayModels } = makeCallbacks();
    const view = new ConfigTabView(callbacks);
    view.mount(container, makeViewModel(makeServerConfig()));

    const urlInput = container.querySelector<HTMLInputElement>('[data-cfg-p1-gw-url]')!;
    urlInput.value = 'https://remote-gw.example.com/v1';
    urlInput.dispatchEvent(new Event('input', { bubbles: true }));

    container.querySelector<HTMLButtonElement>('[data-cfg-gw-fetch]')!.click();

    expect(onFetchGatewayModels).toHaveBeenCalledTimes(1);
    const [url, keyEnv, savePayload] = onFetchGatewayModels.mock.calls[0] as [
      string,
      string,
      ConfigData | undefined,
    ];
    expect(url).toBe('https://remote-gw.example.com/v1');
    expect(keyEnv).toBe('');
    expect(savePayload).toBeDefined();
    expect(savePayload!.phase1.gateway_url).toBe('https://remote-gw.example.com/v1');
    expect(savePayload!.auto_consolidate.cooldown_minutes).toBe(90);
  });

  it('passes saveBeforeProbe when gateway_api_key_env is dirty', () => {
    const container = document.createElement('div');
    const { callbacks, onFetchGatewayModels } = makeCallbacks();
    const view = new ConfigTabView(callbacks);
    view.mount(container, makeViewModel(makeServerConfig()));

    const keyInput = container.querySelector<HTMLInputElement>('[data-cfg-p1-gw-key-env]')!;
    keyInput.value = 'OPENAI_API_KEY';
    keyInput.dispatchEvent(new Event('input', { bubbles: true }));

    container.querySelector<HTMLButtonElement>('[data-cfg-gw-fetch]')!.click();

    expect(onFetchGatewayModels).toHaveBeenCalledTimes(1);
    const [, keyEnv, savePayload] = onFetchGatewayModels.mock.calls[0] as [
      string,
      string,
      ConfigData | undefined,
    ];
    expect(keyEnv).toBe('OPENAI_API_KEY');
    expect(savePayload).toBeDefined();
    expect(savePayload!.phase1.gateway_api_key_env).toBe('OPENAI_API_KEY');
  });

  it('rejects non-http(s) gateway URLs before calling onFetchGatewayModels', () => {
    for (const badUrl of ['', 'ftp://bad.example', 'javascript:alert(1)', 'ws://localhost:8241']) {
      const container = document.createElement('div');
      const { callbacks, onFetchGatewayModels } = makeCallbacks();
      const view = new ConfigTabView(callbacks);
      view.mount(container, makeViewModel(makeServerConfig()));

      const urlInput = container.querySelector<HTMLInputElement>('[data-cfg-p1-gw-url]')!;
      urlInput.value = badUrl;
      urlInput.dispatchEvent(new Event('input', { bubbles: true }));

      container.querySelector<HTMLButtonElement>('[data-cfg-gw-fetch]')!.click();

      expect(onFetchGatewayModels).not.toHaveBeenCalled();
      expect(container.querySelector('.banner-danger')?.textContent).toContain(
        'http:// 或 https://',
      );
    }
  });

  it('rejects raw API keys or invalid env var names in gateway_api_key_env', () => {
    for (const badEnv of ['sk-ant-api03-secret1234', '123_STARTS_WITH_DIGIT', 'HAS SPACE', 'KEY=VAL']) {
      const container = document.createElement('div');
      const { callbacks, onFetchGatewayModels } = makeCallbacks();
      const view = new ConfigTabView(callbacks);
      view.mount(container, makeViewModel(makeServerConfig()));

      const keyInput = container.querySelector<HTMLInputElement>('[data-cfg-p1-gw-key-env]')!;
      keyInput.value = badEnv;
      keyInput.dispatchEvent(new Event('input', { bubbles: true }));

      container.querySelector<HTMLButtonElement>('[data-cfg-gw-fetch]')!.click();

      expect(onFetchGatewayModels).not.toHaveBeenCalled();
      expect(container.querySelector('.banner-danger')?.textContent).toContain(
        '请勿直接粘贴明文密钥',
      );
    }
  });
});

describe('ConfigTabView periodic sync, time window & human-friendly guide', () => {
  it('renders plain-language guide and supports enabling periodic sync with overnight window', () => {
    const container = document.createElement('div');
    const onSave = vi.fn().mockResolvedValue(undefined);
    const view = new ConfigTabView({
      onSave,
      onFetchGatewayModels: vi.fn().mockResolvedValue(undefined),
      onCheckUpdate: vi.fn().mockResolvedValue(undefined),
      onApplyUpdate: vi.fn().mockResolvedValue(undefined),
      onRestartServer: vi.fn().mockResolvedValue(undefined),
    });
    const serverCfg = makeServerConfig({
      backend: 'gateway',
      gateway_url: 'http://127.0.0.1:8241',
      gateway_model: 'demo-model',
    });
    view.mount(container, makeViewModel(serverCfg));

    // Plain-language 2-step overview guide is visible.
    expect(container.querySelector('.config-intro-card')?.textContent).toContain('粗提炼');
    expect(container.querySelector('.config-intro-card')?.textContent).toContain('精汇总');

    // Periodic interval & window inputs are hidden while disabled (default 0).
    expect(container.querySelector('[data-cfg-periodic-interval]')).toBeNull();
    expect(container.querySelector('[data-cfg-periodic-window-enabled]')).toBeNull();

    // Turn on periodic sync -> defaults to 60 minutes, shows interval & window toggle.
    const periodicToggle = container.querySelector<HTMLInputElement>('[data-cfg-periodic-enabled]')!;
    periodicToggle.checked = true;
    periodicToggle.dispatchEvent(new Event('change', { bubbles: true }));

    expect(
      container.querySelector<HTMLInputElement>('[data-cfg-periodic-interval]')?.value,
    ).toBe('60');
    expect(container.querySelector('[data-cfg-periodic-status-banner]')?.textContent).toContain(
      '全天候',
    );

    // Click 30-minute preset chip.
    container.querySelector<HTMLButtonElement>('[data-cfg-periodic-preset="30"]')!.click();
    expect(
      container.querySelector<HTMLInputElement>('[data-cfg-periodic-interval]')?.value,
    ).toBe('30');

    // Enable time window -> shows start/end inputs, then click overnight 22:00-06:00 preset.
    const winToggle = container.querySelector<HTMLInputElement>('[data-cfg-periodic-window-enabled]')!;
    winToggle.checked = true;
    winToggle.dispatchEvent(new Event('change', { bubbles: true }));

    container
      .querySelector<HTMLButtonElement>('[data-cfg-window-preset-start="22:00"]')!
      .click();
    expect(
      container.querySelector<HTMLInputElement>('[data-cfg-periodic-window-start]')?.value,
    ).toBe('22:00');
    expect(
      container.querySelector<HTMLInputElement>('[data-cfg-periodic-window-end]')?.value,
    ).toBe('06:00');

    // Save payload includes all 4 periodic fields accurately.
    container.querySelector<HTMLButtonElement>('[data-cfg-save]')!.click();
    expect(onSave).toHaveBeenCalledTimes(1);
    const saved = onSave.mock.calls[0][0] as ConfigData;
    expect(saved.auto_consolidate.periodic_interval_minutes).toBe(30);
    expect(saved.auto_consolidate.periodic_window_enabled).toBe(true);
    expect(saved.auto_consolidate.periodic_window_start).toBe('22:00');
    expect(saved.auto_consolidate.periodic_window_end).toBe('06:00');
  });

  it('rejects identical start and end time when periodic time window is enabled', () => {
    const container = document.createElement('div');
    const onSave = vi.fn().mockResolvedValue(undefined);
    const view = new ConfigTabView({
      onSave,
      onFetchGatewayModels: vi.fn().mockResolvedValue(undefined),
      onCheckUpdate: vi.fn().mockResolvedValue(undefined),
      onApplyUpdate: vi.fn().mockResolvedValue(undefined),
      onRestartServer: vi.fn().mockResolvedValue(undefined),
    });
    const serverCfg = makeServerConfig({
      backend: 'native',
    });
    serverCfg.config.auto_consolidate.periodic_interval_minutes = 60;
    serverCfg.config.auto_consolidate.periodic_window_enabled = true;
    serverCfg.config.auto_consolidate.periodic_window_start = '10:00';
    serverCfg.config.auto_consolidate.periodic_window_end = '10:00';
    view.mount(container, makeViewModel(serverCfg));

    // Native mode renders the /automation prompt helper instead of the gateway banner.
    expect(container.querySelector('[data-cfg-native-automation-box]')).not.toBeNull();
    expect(container.querySelector('[data-cfg-automation-prompt]')?.textContent).toContain(
      '/automation',
    );
    expect(container.querySelector('[data-cfg-automation-prompt]')?.textContent).toContain(
      '10:00–10:00',
    );

    container.querySelector<HTMLButtonElement>('[data-cfg-save]')!.click();
    expect(onSave).not.toHaveBeenCalled();
    expect(container.querySelector('.banner-danger')?.textContent).toContain(
      '开始时间与结束时间不能相同',
    );
  });

  it('keeps periodic interval input visible when cleared and does not trap Save on hidden blank time window', () => {
    const container = document.createElement('div');
    const onSave = vi.fn().mockResolvedValue(undefined);
    const view = new ConfigTabView({
      onSave,
      onFetchGatewayModels: vi.fn().mockResolvedValue(undefined),
      onCheckUpdate: vi.fn().mockResolvedValue(undefined),
      onApplyUpdate: vi.fn().mockResolvedValue(undefined),
      onRestartServer: vi.fn().mockResolvedValue(undefined),
    });
    const serverCfg = makeServerConfig({
      backend: 'gateway',
      gateway_url: 'http://127.0.0.1:8241',
      gateway_model: 'demo-model',
    });
    serverCfg.config.auto_consolidate.periodic_interval_minutes = 60;
    serverCfg.config.auto_consolidate.periodic_window_enabled = true;
    serverCfg.config.auto_consolidate.periodic_window_start = '09:00';
    serverCfg.config.auto_consolidate.periodic_window_end = '23:00';
    view.mount(container, makeViewModel(serverCfg));

    // Live typing into periodic interval updates the gateway status banner immediately.
    const intervalInput = container.querySelector<HTMLInputElement>('[data-cfg-periodic-interval]')!;
    intervalInput.value = '45';
    intervalInput.dispatchEvent(new Event('input', { bubbles: true }));
    expect(container.querySelector('[data-cfg-periodic-status-banner]')?.textContent).toContain(
      '45 分钟',
    );

    // Clearing the interval and clicking Save shows validation error WITHOUT hiding the input.
    intervalInput.value = '';
    intervalInput.dispatchEvent(new Event('input', { bubbles: true }));
    container.querySelector<HTMLButtonElement>('[data-cfg-save]')!.click();
    expect(onSave).not.toHaveBeenCalled();
    expect(container.querySelector('.banner-danger')?.textContent).toContain('定时同步间隔');
    expect(container.querySelector('[data-cfg-periodic-interval]')).not.toBeNull();
    expect(
      container.querySelector<HTMLInputElement>('[data-cfg-periodic-enabled]')?.checked,
    ).toBe(true);

    // Restore valid interval, blank the time window start, then toggle window restriction OFF:
    // Save must succeed by normalizing the hidden blank window instead of deadlocking.
    const intervalAfter = container.querySelector<HTMLInputElement>('[data-cfg-periodic-interval]')!;
    intervalAfter.value = '30';
    intervalAfter.dispatchEvent(new Event('input', { bubbles: true }));
    const startInput = container.querySelector<HTMLInputElement>('[data-cfg-periodic-window-start]')!;
    startInput.value = '';
    startInput.dispatchEvent(new Event('input', { bubbles: true }));
    const winToggle = container.querySelector<HTMLInputElement>('[data-cfg-periodic-window-enabled]')!;
    winToggle.checked = false;
    winToggle.dispatchEvent(new Event('change', { bubbles: true }));

    container.querySelector<HTMLButtonElement>('[data-cfg-save]')!.click();
    expect(onSave).toHaveBeenCalledTimes(1);
    const saved = onSave.mock.calls[0][0] as ConfigData;
    expect(saved.auto_consolidate.periodic_interval_minutes).toBe(30);
    expect(saved.auto_consolidate.periodic_window_enabled).toBe(false);
    expect(saved.auto_consolidate.periodic_window_start).toBe('09:00');
  });
});

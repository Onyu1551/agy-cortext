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

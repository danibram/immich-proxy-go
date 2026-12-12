import { createSignal, untrack } from 'solid-js';
import { isPostHogAllowed, readPostHogConfig } from './env';
import type { ShareContextProperties } from './types';

type Client = typeof import('posthog-js').default;
const [client, setClient] = createSignal<Client>();
let loading: Promise<void> | undefined;
let ready = false;
const readyCallbacks: Array<() => void> = [];
const pending: Array<(sdk: Client) => void> = [];

function notifyReady() {
  ready = true;
  for (const cb of readyCallbacks.splice(0)) cb();
}

function route() {
  const path = window.location.pathname;
  if (path.startsWith('/s/')) return '/s/:slug';
  if (path.startsWith('/share/')) return '/share/:key';
  return '/';
}

const shareProperties = new Set([
  'token', 'distinct_id', '$device_id', '$session_id', '$lib', '$lib_version',
  'app', 'page', 'share_route_type', 'link_type', 'asset_count', 'allow_upload',
  'allow_download', 'show_metadata', 'asset_type', 'source', 'zip', 'success',
  'invalid_password', 'attempt', 'max_attempts', 'file_count', 'completed_count',
  'duplicate_count', 'failed_count', 'locale',
]);

async function loadClient() {
  const phConfig = readPostHogConfig();
  const { default: sdk } = await import('posthog-js');
  const shared = route() !== '/';
  sdk.init(phConfig.apiKey, {
    api_host: phConfig.host,
    autocapture: !shared && phConfig.autocapture,
    capture_pageview: false,
    capture_pageleave: true,
    disable_session_recording: shared || phConfig.disableSessionRecording,
    persistence: 'localStorage+cookie',
    respect_dnt: true,
    save_referrer: false,
    save_campaign_params: false,
    get_current_url: () => window.location.origin + route(),
    before_send(event) {
      if (!shared && route() === '/') return event;
      const properties = Object.fromEntries(
        Object.entries(event.properties).filter(([name, value]) =>
          shareProperties.has(name) && ['number', 'boolean', 'string'].includes(typeof value)
        )
      );
      properties.$current_url = window.location.origin + route();
      properties.$pathname = route();
      return { uuid: event.uuid, event: event.event, timestamp: event.timestamp, properties };
    },
  });
  sdk.register({ app: 'immich-proxy-go' });
  setClient(sdk);
  for (const send of pending.splice(0)) send(sdk);
  sdk.onFeatureFlags(notifyReady);
  window.setTimeout(() => {
    if (!ready) notifyReady();
  }, 1500);
}

export function initAnalytics(): Promise<void> | undefined {
  if (typeof window === 'undefined' || !isPostHogAllowed()) return;
  loading ??= loadClient().catch(() => {
    pending.length = 0;
    notifyReady();
  });
  return loading;
}

function send(action: (sdk: Client) => void) {
  const sdk = untrack(client);
  if (sdk) action(sdk);
  else if (loading && !ready && pending.length < 32) pending.push(action);
}

export function onAnalyticsReady(callback: () => void): void {
  if (ready) callback();
  else readyCallbacks.push(callback);
}

export function capturePageview(): void {
  const path = route();
  send(sdk => sdk.capture('$pageview', { $current_url: path }));
}

export function captureEvent(
  event: string,
  properties?: Record<string, string | number | boolean | null | undefined>
): void {
  send(sdk => sdk.capture(event, properties));
}

export function registerShareContext(properties: ShareContextProperties): void {
  send(sdk => sdk.register(properties));
}

export function unregisterShareContext(): void {
  send(sdk => {
    for (const key of ['share_route_type', 'link_type', 'asset_count', 'allow_upload', 'allow_download', 'show_metadata']) {
      sdk.unregister(key);
    }
  });
}

export function registerPage(page: 'home' | 'share'): void {
  send(sdk => sdk.register({ page }));
}

export function unregisterPage(): void {
  send(sdk => sdk.unregister('page'));
}

export function isFeatureEnabled(flag: string, defaultValue = true): boolean {
  return client()?.isFeatureEnabled(flag) ?? defaultValue;
}

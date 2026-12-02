import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import App from '../App.svelte';
import { App as State } from '../lib/app.svelte';
import { nav } from '../lib/nav.svelte';
import { en } from '../i18n/en';
import { setCatalogue, t } from '../i18n';
import { TENANT, fakeServer, ok, signedIn } from '../test-support';

beforeEach(() => {
  setCatalogue(en, 'en');
  nav.go('/domains/one.test/backup', true);
});
afterEach(cleanup);

const settings = { endpoint: 'https://s3.example-cloud.com', region: 'eu-west-3', bucket: 'one-backup', prefix: 'rusty', path_style: true, interval_hours: 168, start_hour: 3, keep: 2 };
const state = (over: Record<string, unknown> = {}) => ({
  configured: true,
  platform_enabled: true,
  enabled: false,
  settings,
  access_key_set: true,
  secret_key_set: true,
  check_status: 'unchecked',
  checked_at: null,
  next_run_at: null,
  last_state: 'never',
  last_word: '',
  runs: [],
  ...over,
});
const base = { 'GET /api/v1/domains': ok({ items: [{ id: 7, name: 'one.test', status: 'active' }], next: null }) };

describe('backup of a domain', () => {
  it('is off, says what it is, and cannot be turned on before a test passed', async () => {
    const s = fakeServer(signedIn(TENANT, { ...base, 'GET /api/v1/domains/one.test/backup': ok(state()) }));
    render(App, { app: new State(s.client) });
    expect(await screen.findByText(t('backup.off'))).toBeTruthy();
    expect(screen.getByText(t('backup.intro'))).toBeTruthy();
    expect((screen.getByRole('button', { name: t('backup.turnOn') }) as HTMLButtonElement).disabled).toBe(true);
    expect(screen.getByText(t('backup.needCheck'))).toBeTruthy();
    expect((screen.getByLabelText(t('storage.endpoint')) as HTMLInputElement).value).toBe('https://s3.example-cloud.com');
  });

  it('queues a test and turns the backup on after it passed', async () => {
    const passed = state({ check_status: 'ok', checked_at: 1700000000 });
    const s = fakeServer(
      signedIn(TENANT, {
        ...base,
        'GET /api/v1/domains/one.test/backup': ok(passed),
        'POST /api/v1/domains/one.test/backup/check': ok({ queued: true }),
        'POST /api/v1/domains/one.test/backup/switch': ok({ ...passed, enabled: true, next_run_at: 1700100000 }),
        'POST /api/v1/domains/one.test/backup/run': ok({ queued: true }),
      }),
    );
    render(App, { app: new State(s.client) });
    await fireEvent.click(await screen.findByRole('button', { name: t('backup.check') }));
    expect(await screen.findByText(t('backup.checkQueued'))).toBeTruthy();
    await fireEvent.click(screen.getByRole('button', { name: t('backup.turnOn') }));
    expect(await screen.findByText(t('backup.turnedOn'))).toBeTruthy();
    expect(s.last('POST /api/v1/domains/one.test/backup/switch')?.body).toEqual({ enabled: true });
    expect(s.last('POST /api/v1/domains/one.test/backup/switch')?.headers['X-CSRF-Token']).toBe(TENANT.csrf);
    expect(screen.getByRole('button', { name: t('backup.turnOff') })).toBeTruthy();
    await fireEvent.click(screen.getByRole('button', { name: t('backup.runNow') }));
    expect(await screen.findByText(t('backup.runQueued'))).toBeTruthy();
    expect(s.last('POST /api/v1/domains/one.test/backup/run')).toBeTruthy();
  });

  it('saves the schedule without sending keys that were not entered, and sends both when they are', async () => {
    const s = fakeServer(signedIn(TENANT, { ...base, 'GET /api/v1/domains/one.test/backup': ok(state()), 'PUT /api/v1/domains/one.test/backup': ok(state({ settings: { ...settings, keep: 5 } })) }));
    render(App, { app: new State(s.client) });
    const keep = (await screen.findByLabelText(t('backup.keep'))) as HTMLInputElement;
    await fireEvent.input(keep, { target: { value: '5' } });
    await fireEvent.submit(keep.closest('form')!);
    expect(await screen.findByText(t('backup.saved'))).toBeTruthy();
    expect(s.last('PUT /api/v1/domains/one.test/backup')?.body).toEqual({ ...settings, keep: 5 });

    await fireEvent.input(screen.getByLabelText(t('storage.accessKey')), { target: { value: 'AKIA' } });
    await fireEvent.input(screen.getByLabelText(t('storage.secretKey')), { target: { value: 'sekret' } });
    await fireEvent.submit(keep.closest('form')!);
    await screen.findByText(t('backup.saved'));
    expect(s.last('PUT /api/v1/domains/one.test/backup')?.body).toMatchObject({ access_key: 'AKIA', secret_key: 'sekret' });
  });

  it('asks for the keys the first time and lists the latest runs in words', async () => {
    const fresh = fakeServer(signedIn(TENANT, { ...base, 'GET /api/v1/domains/one.test/backup': ok(state({ configured: false, settings: null, access_key_set: false, secret_key_set: false })) }));
    render(App, { app: new State(fresh.client) });
    expect(((await screen.findByLabelText(t('storage.accessKey'))) as HTMLInputElement).required).toBe(true);
    cleanup();

    const runs = [
      { started_at: 1700000000, finished_at: 1700000100, state: 'ok', word: '', accounts: 3, messages: 120, bytes: 2048 },
      { started_at: 1699900000, finished_at: 1699900050, state: 'failed', word: 'refused', accounts: 0, messages: 0, bytes: 0 },
    ];
    const s = fakeServer(signedIn(TENANT, { ...base, 'GET /api/v1/domains/one.test/backup': ok(state({ runs, last_state: 'failed', last_word: 'refused' })) }));
    render(App, { app: new State(s.client) });
    expect((await screen.findAllByText(t('backup.word.refused'))).length).toBe(2);
    expect(screen.getByText(t('backup.runSize', { accounts: 3, messages: 120, size: '2 KB' }))).toBeTruthy();
  });
});

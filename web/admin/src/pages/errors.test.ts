import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import App from '../App.svelte';
import { App as State } from '../lib/app.svelte';
import { nav } from '../lib/nav.svelte';
import { en } from '../i18n/en';
import { setCatalogue, t } from '../i18n';
import { PLATFORM, fakeServer, ok, signedIn } from '../test-support';

beforeEach(() => {
  setCatalogue(en, 'en');
  nav.go('/errors', true);
});
afterEach(cleanup);

const line = (id: number, recipient: string, event: string) => ({ id, domain: 'one.test', direction: 'out', at: 1700000000, sender: 'a@one.test', recipient, event, remote: 'mx.far.example', status: '5.7.0', detail: 'blocked' });

describe('errors', () => {
  it('lists what went wrong and filters by kind', async () => {
    const s = fakeServer(
      signedIn(PLATFORM, {
        'GET /api/v1/errors?days=7': () => ok({ items: [line(2, 'late@far.example', 'deferred'), line(1, 'no@far.example', 'bounced')], system: [{ id: 1, domain: null, at: 1700000000, source: 'storage-check', detail: 'denied' }], next: null }),
        'GET /api/v1/errors?event=bounced&days=7': () => ok({ items: [line(1, 'no@far.example', 'bounced')], system: [], next: null }),
      }),
    );
    render(App, { app: new State(s.client) });
    const table = await screen.findByRole('table', { name: t('errors.title') });
    expect(within(table).getByText('late@far.example', { exact: false })).toBeTruthy();
    expect(screen.getByText(t('errors.source.storage-check'))).toBeTruthy();
    await fireEvent.change(screen.getByLabelText(t('errors.kind')), { target: { value: 'bounced' } });
    await waitFor(() => expect(within(screen.getByRole('table', { name: t('errors.title') })).queryByText('late@far.example', { exact: false })).toBeNull());
    expect(s.last('GET /api/v1/errors?event=bounced&days=7')).toBeTruthy();
  });
});

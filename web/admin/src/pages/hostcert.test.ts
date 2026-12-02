import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import App from '../App.svelte';
import { App as State } from '../lib/app.svelte';
import { nav } from '../lib/nav.svelte';
import { en } from '../i18n/en';
import { setCatalogue, t } from '../i18n';
import { TENANT, fakeServer, ok, signedIn } from '../test-support';

beforeEach(() => {
  setCatalogue(en, 'en');
  nav.go('/domains/example.org/dns', true);
});
afterEach(cleanup);

const D1 = { id: 7, name: 'example.org', status: 'active' };
const base = {
  'GET /api/v1/domains': ok({ items: [D1], next: null }),
  'GET /api/v1/domains/example.org/dns': ok({ records: [], warnings: [] }),
};
const host = (over: Record<string, unknown> = {}) => ({ host: 'mail.example.org', state: 'pending', cert_source: 'none', cert_not_after: null, ...over });

describe('the certificate of a host', () => {
  it('says there is none yet, uploads one the domain administrator pastes, and shows that it is theirs and when it ends', async () => {
    const uploaded = { mail: host({ state: 'ready', cert_source: 'uploaded', cert_not_after: 3786912000 }), admin: null };
    const s = fakeServer(
      signedIn(TENANT, {
        ...base,
        'GET /api/v1/domains/example.org/hosts': ok({ mail: host(), admin: null }),
        'PUT /api/v1/domains/example.org/hosts/mail/certificate': ok(uploaded),
      }),
    );
    render(App, { app: new State(s.client) });
    expect(await screen.findByText(t('hosts.cert.none'))).toBeTruthy();
    await fireEvent.click(screen.getByRole('button', { name: t('hosts.cert.upload') }));
    const form = within(screen.getByRole('form', { name: t('hosts.cert.upload') }));
    await fireEvent.input(form.getByLabelText(t('hosts.cert.certificate')), { target: { value: '  -----BEGIN CERTIFICATE-----\nabc\n-----END CERTIFICATE-----  ' } });
    await fireEvent.input(form.getByLabelText(t('hosts.cert.key')), { target: { value: '-----BEGIN PRIVATE KEY-----\nxyz\n-----END PRIVATE KEY-----' } });
    await fireEvent.click(form.getByRole('button', { name: t('hosts.cert.save') }));
    expect(await screen.findByText(t('hosts.cert.saved'))).toBeTruthy();
    const sent = s.last('PUT /api/v1/domains/example.org/hosts/mail/certificate');
    expect(sent?.body).toEqual({ certificate: '-----BEGIN CERTIFICATE-----\nabc\n-----END CERTIFICATE-----', private_key: '-----BEGIN PRIVATE KEY-----\nxyz\n-----END PRIVATE KEY-----' });
    expect(sent?.headers['X-CSRF-Token']).toBe(TENANT.csrf);
    expect(screen.getByText(/Your own certificate, valid until/)).toBeTruthy();
    expect(screen.queryByRole('form', { name: t('hosts.cert.upload') }), 'the form closes').toBeNull();
    expect(document.body.innerHTML).not.toContain('PRIVATE KEY');
  });

  it('says in words why a certificate was refused, and lets an uploaded one be removed', async () => {
    const withCert = { mail: host({ state: 'ready', cert_source: 'uploaded', cert_not_after: 3786912000 }), admin: null };
    const s = fakeServer(
      signedIn(TENANT, {
        ...base,
        'GET /api/v1/domains/example.org/hosts': ok(withCert),
        'PUT /api/v1/domains/example.org/hosts/mail/certificate': { status: 400, body: { error: 'invalid', reason: 'the certificate has expired' } },
        'DELETE /api/v1/domains/example.org/hosts/mail/certificate': ok({ mail: host(), admin: null }),
      }),
    );
    render(App, { app: new State(s.client) });
    await fireEvent.click(await screen.findByRole('button', { name: t('hosts.cert.replace') }));
    const form = within(screen.getByRole('form', { name: t('hosts.cert.upload') }));
    await fireEvent.input(form.getByLabelText(t('hosts.cert.certificate')), { target: { value: 'x' } });
    await fireEvent.input(form.getByLabelText(t('hosts.cert.key')), { target: { value: 'y' } });
    await fireEvent.click(form.getByRole('button', { name: t('hosts.cert.save') }));
    expect(await screen.findByText(t('error.cert.expired'))).toBeTruthy();
    await fireEvent.click(screen.getByRole('button', { name: t('hosts.cert.remove') }));
    expect(await screen.findByText(t('hosts.cert.removed'))).toBeTruthy();
    expect(screen.getByText(t('hosts.cert.none'))).toBeTruthy();
  });
});

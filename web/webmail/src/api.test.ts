import { describe, expect, it } from 'vitest';
import { addressesOf, ApiError, createApi } from './api';

interface Seen {
  path: string;
  init?: RequestInit;
}

function fake(replies: Array<{ status?: number; body: unknown }>): { doFetch: (p: string, i?: RequestInit) => Promise<Response>; seen: Seen[] } {
  const seen: Seen[] = [];
  const doFetch = async (path: string, init?: RequestInit): Promise<Response> => {
    seen.push({ path, init });
    const r = replies.shift() ?? { status: 500, body: {} };
    return new Response(JSON.stringify(r.body), { status: r.status ?? 200, headers: { 'content-type': 'application/json' } });
  };
  return { doFetch, seen };
}

describe('api', () => {
it('asks for contacts with the query escaped and returns the items', async () => {    const { doFetch, seen } = fake([{ body: { items: [{ name: 'Ada', email: 'ada@example.org' }] } }]);    const found = await createApi(doFetch).contacts('a b&c');    expect(seen[0]?.path).toBe('/api/v1/contacts?q=a%20b%26c');    expect(found).toEqual([{ name: 'Ada', email: 'ada@example.org' }]);  });
  it('remembers the token of the session and sends it, with JSON, on every change', async () => {
    const { doFetch, seen } = fake([{ body: { address: 'a@b.test', csrf: 'tok' } }, { body: { id: 7 } }, { body: {} }]);
    const api = createApi(doFetch);
    await api.signIn('a@b.test', 'pw');
    expect(seen[0]?.init?.headers).toMatchObject({ 'content-type': 'application/json', 'x-csrf-token': '' });
    await api.send({ to: ['x@y.test'], cc: [], bcc: [], subject: 's', text: 't' });
    expect(seen[1]?.init?.headers).toMatchObject({ 'x-csrf-token': 'tok', 'content-type': 'application/json' });
    await api.withdraw(7);
    expect(seen[2]?.init?.method).toBe('DELETE');
    expect(seen[2]?.init?.body).toBeUndefined();
  });

  it('reads with GET and no token, and a failure is the fixed code of the server', async () => {
    const { doFetch, seen } = fake([{ body: { items: [] } }, { status: 401, body: { error: 'unauthorized' } }]);
    const api = createApi(doFetch);
    expect(await api.folders()).toEqual([]);
    expect(seen[0]?.init?.headers).toEqual({});
    await expect(api.me()).rejects.toMatchObject({ status: 401, code: 'unauthorized' });
  });

  it('an unreachable server is a network error and not a crash', async () => {
    const api = createApi(() => Promise.reject(new TypeError('failed')));
    const e = await api.me().catch((x: unknown) => x);
    expect(e).toBeInstanceOf(ApiError);
    expect(e).toMatchObject({ status: 0, code: 'network' });
  });

  it('a write refused as forbidden gets the current token once and is sent again with it', async () => {
    const { doFetch, seen } = fake([{ body: { address: 'a@b.test', csrf: 'old' } }, { status: 403, body: { error: 'forbidden' } }, { body: { address: 'a@b.test', csrf: 'new' } }, { body: { id: 5 } }]);
    const api = createApi(doFetch);
    await api.signIn('a@b.test', 'pw');
    const sent = await api.send({ to: ['x@y.test'], cc: [], bcc: [], subject: 's', text: 't' });
    expect(sent).toEqual({ id: 5 });
    expect(seen.map((s) => `${s.init?.method} ${s.path}`)).toEqual(['POST /api/v1/session', 'POST /api/v1/send', 'GET /api/v1/me', 'POST /api/v1/send']);
    expect(seen[1]?.init?.headers).toMatchObject({ 'x-csrf-token': 'old' });
    expect(seen[3]?.init?.headers).toMatchObject({ 'x-csrf-token': 'new' });
  });

  it('a second refusal, or a session that is gone, is the error and the write is not sent a third time', async () => {
    const twice = fake([{ status: 403, body: { error: 'forbidden' } }, { body: { address: 'a@b.test', csrf: 'new' } }, { status: 403, body: { error: 'forbidden' } }]);
    await expect(createApi(twice.doFetch).send({ to: [], cc: [], bcc: [], subject: '', text: '' })).rejects.toMatchObject({ status: 403, code: 'forbidden' });
    expect(twice.seen).toHaveLength(3);
    const gone = fake([{ status: 403, body: { error: 'forbidden' } }, { status: 401, body: { error: 'unauthorized' } }]);
    await expect(createApi(gone.doFetch).send({ to: [], cc: [], bcc: [], subject: '', text: '' })).rejects.toMatchObject({ status: 403, code: 'forbidden' });
    expect(gone.seen).toHaveLength(2);
    // A sign-in that is refused is not retried (it has no token to refresh).
    const login = fake([{ status: 403, body: { error: 'forbidden' } }]);
    await expect(createApi(login.doFetch).signIn('a@b.test', 'pw')).rejects.toMatchObject({ status: 403 });
    expect(login.seen).toHaveLength(1);
  });

  it('a page is asked for by cursor', async () => {
    const { doFetch, seen } = fake([{ body: { items: [], next: null } }]);
    await createApi(doFetch).messages(4, 120);
    expect(seen[0]?.path).toBe('/api/v1/folders/4/messages?limit=50&before=120');
  });

  it('the addresses of a field are split at commas, semicolons and spaces', () => {
    expect(addressesOf('a@x.test, b@y.test;c@z.test  d@w.test,')).toEqual(['a@x.test', 'b@y.test', 'c@z.test', 'd@w.test']);
    expect(addressesOf('  ')).toEqual([]);
  });
});

describe('two people in one browser', () => {
  it('a refused write is not sent again as the other person', async () => {
    const { doFetch, seen } = fake([{ body: { address: 'a@b.test', csrf: 'old' } }, { status: 403, body: { error: 'forbidden' } }, { body: { address: 'x@b.test', csrf: 'new' } }]);
    const api = createApi(doFetch);
    await api.signIn('a@b.test', 'pw');
    await expect(api.send({ to: [], cc: [], bcc: [], subject: '', text: '' })).rejects.toMatchObject({ status: 403 });
    expect(seen).toHaveLength(3);
  });
});

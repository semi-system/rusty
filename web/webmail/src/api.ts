/** The client of the webmail API (docs/design-webmail.md). The CSRF token lives in memory only; the session is the `__Host-` cookie the browser keeps. */

import type { Block } from './rich';

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    /** What else the server said (a refused script: the line and the words of the parser). */
    readonly detail: Record<string, unknown> = {},
  ) {
    super(code);
  }
}

export interface Me {
  address: string;
  csrf: string;
}
export interface Folder {
  id: number;
  name: string;
  role: string;
  parent: number | null;
  messages: number;
  unseen: number;
}
export interface Flags {
  seen: boolean;
  flagged: boolean;
  answered: boolean;
  draft: boolean;
}
export interface Item {
  id: number;
  uid: number;
  subject: string;
  from: string;
  date: number;
  size: number;
  flags: Flags;
  /** Of a search: the folder it is in. */
  folder?: number;
}
export interface Page {
  items: Item[];
  next: number | null;
}
export interface Attachment {
  name: string | null;
  content_type: string;
  size: number;
}
export interface Message {
  id: number;
  folder: number;
  date: number;
  size: number;
  flags: Flags;
  from: string;
  to: string;
  cc: string;
  bcc: string;
  subject: string;
  message_id: string;
  reply_to?: string;
  /** Of a draft: what it answers. */
  in_reply_to?: string;
  text: string;
  text_truncated: boolean;
  html_only: boolean;
  has_html: boolean;
  attachments: Attachment[];
}
export interface OutboxItem {
  id: number;
  subject: string;
  recipients: string[];
  state: 'queued' | 'sending' | 'sent' | 'failed';
  error: string | null;
  created: number;
  finished: number | null;
  /** A scheduled message is not sent before this time. */
  send_at?: number | null;
}
/** A file of a message being written: a new one with its bytes (base64), or one a message of the person already has. */
export type FileRef = { message: number; part: number } | { name: string; content_type: string; data: string };

export interface Draft {
  to: string[];
  cc: string[];
  bcc: string[];
  subject: string;
  text: string;
  in_reply_to?: string;
  attachments?: FileRef[];
  /** The text with its formatting. */
  rich?: Block[];
  /** Send at this time (unix seconds) instead of now. */
  send_at?: number;
  /// The draft this was made from; it is removed when the message is queued.
  draft_id?: number;
}
export interface AppPassword {
  id: number;
  label: string;
  created: number;
  last_used: number | null;
}
export interface TotpStatus {
  available: boolean;
  enabled: boolean;
  pending: boolean;
}
export interface ScriptInfo {
  name: string;
  active: boolean;
  size: number;
}
export interface Scripts {
  scripts: ScriptInfo[];
  max_scripts: number;
  max_bytes: number;
}
export type Action = 'read' | 'unread' | 'flag' | 'unflag' | 'move' | 'copy' | 'delete';

/** A suggestion for an address field: a name and one address. */
export interface Contact {
  name: string;
  email: string;
}

/** What an import of contacts did, summed over its requests. */
export interface ImportResult {
  imported: number;
  updated: number;
  invalid: number;
  duplicates: number;
}

/** An event the person adds: UTC seconds (a whole-day event: UTC midnights of its first day and the day after its last). */
/** A change to one event: only the fields given change (a time is `start` and `end` together, in UTC seconds; an empty `location` removes the place). */
export interface EditEvent {
  uid: string;
  summary?: string;
  location?: string;
  start?: number;
  end?: number;
  all_day?: boolean;
}

export interface NewEvent {
  summary: string;
  location: string;
  start: number;
  end: number;
  all_day: boolean;
}

/** One event of the agenda: a UTC time is shown in the reader's zone, any other as the wall clock it states. */
export interface AgendaItem {
  uid: string;
  summary: string;
  location: string;
  start: number;
  end: number;
  all_day: boolean;
  utc: boolean;
  tzid: string | null;
  unexpanded: boolean;
  /** Part of a series: shown, and changed or removed in the program that made it. */
  recurring: boolean;
  calendar: string;
}

export interface AgendaPage {
  items: AgendaItem[];
  truncated: boolean;
}

export interface Api {
  me(): Promise<Me>;
  signIn(address: string, password: string, code?: string): Promise<Me>;
  signOut(): Promise<void>;
  folders(): Promise<Folder[]>;
  messages(folder: number, before?: number, q?: string): Promise<Page>;
  /** The messages of every folder whose subject, sender or recipients hold the words (any case, accents or not). */
  search(q: string, before?: number): Promise<Page>;
  createFolder(name: string): Promise<void>;
  renameFolder(id: number, name: string): Promise<void>;
  deleteFolder(id: number): Promise<void>;
  message(id: number): Promise<Message>;
  actions(ids: number[], action: Action, folder?: number): Promise<{ applied: number; missing: number[] }>;
  emptyFolder(folder: number): Promise<void>;
  send(draft: Draft): Promise<{ id: number }>;
  saveDraft(draft: Draft, replaces?: number): Promise<{ id: number }>;
  outbox(): Promise<OutboxItem[]>;
  withdraw(id: number): Promise<void>;
  rawUrl(id: number): string;
  htmlUrl(id: number): string;
  attachmentUrl(id: number, n: number): string;
  appPasswords(): Promise<AppPassword[]>;
  createAppPassword(label: string, password: string): Promise<{ id: number; label: string; secret: string }>;
  revokeAppPassword(id: number): Promise<void>;
  scripts(): Promise<Scripts>;
  script(name: string): Promise<{ name: string; body: string }>;
  saveScript(name: string, body: string): Promise<void>;
  activateScript(name: string | null): Promise<void>;
  deleteScript(name: string): Promise<void>;
  totpStatus(): Promise<TotpStatus>;
  totpBegin(password: string): Promise<{ secret: string; uri: string }>;
  totpConfirm(code: string): Promise<{ recovery: string[] }>;
  totpDisable(password: string, code: string): Promise<void>;
  settings(): Promise<{ signature: string }>;
  saveSettings(signature: string): Promise<{ signature: string }>;
  /** The contacts of the person whose name or address holds `q` (two characters or more): what the composer suggests. */
  contacts(q: string): Promise<Contact[]>;
  /** The events of the person that meet `[from, to)` (unix seconds), the repeating ones expanded. */
  events(from: number, to: number): Promise<AgendaPage>;
  /** Adds the cards of the text of a .vcf file to the address book. */
  importContacts(vcf: string): Promise<ImportResult>;
  /** Adds one event to the default calendar. */
  createEvent(e: NewEvent): Promise<void>;
  /** Changes one event of the person; the rest of it stays as the program that made it wrote it. */
  changeEvent(e: EditEvent): Promise<void>;
  /** Removes one event (a series whole) by the person's own delete. */
  removeEvent(uid: string): Promise<void>;
}

type Fetch = (input: string, init?: RequestInit) => Promise<Response>;

/** The API over `fetch`. A state-changing call carries the token of the session and says it is JSON; any failure is an `ApiError` with the fixed code of the server. */
export function createApi(doFetch: Fetch = (i, init) => fetch(i, init)): Api {
  let csrf = '';
  let address = '';
  async function call<T>(method: string, path: string, body?: unknown, retry = true): Promise<T> {
    const headers: Record<string, string> = {};
    const init: RequestInit = { method, headers, credentials: 'same-origin' };
    if (method !== 'GET') {
      headers['content-type'] = 'application/json';
      headers['x-csrf-token'] = csrf;
      if (method !== 'DELETE') {
        init.body = JSON.stringify(body ?? {});
      }
    }
    let res: Response;
    try {
      res = await doFetch(path, init);
    } catch {
      throw new ApiError(0, 'network');
    }
    let data: unknown;
    try {
      data = await res.json();
    } catch {
      data = null;
    }
    if (!res.ok) {
      const code = typeof data === 'object' && data !== null && 'error' in data ? String((data as { error: unknown }).error) : 'unknown';
      const refused = new ApiError(res.status, code, typeof data === 'object' && data !== null ? (data as Record<string, unknown>) : {});
      // A write refused as `forbidden` was not carried out. When the page's token is not the session's (the person signed in again in another tab, which made a new session), ask for the current token once and send the write again.
      if (retry && res.status === 403 && code === 'forbidden' && method !== 'GET' && path !== '/api/v1/session') {
        try {
          const now = await call<Me>('GET', '/api/v1/me', undefined, false);
          // Another person signed in meanwhile: what this page was writing is not sent as them.
          if (address !== '' && now.address !== address) throw refused;
          remember(now);
        } catch {
          throw refused;
        }
        return call<T>(method, path, body, false);
      }
      throw refused;
    }
    return data as T;
  }
  const remember = (m: Me): Me => {
    csrf = m.csrf;
    address = m.address;
    return m;
  };
  return {
    me: async () => remember(await call<Me>('GET', '/api/v1/me')),
    signIn: async (address, password, code) => remember(await call<Me>('POST', '/api/v1/session', code === undefined ? { address, password } : { address, password, code })),
    signOut: async () => {
      await call('DELETE', '/api/v1/session');
      csrf = '';
    },
    folders: async () => (await call<{ items: Folder[] }>('GET', '/api/v1/folders')).items,
    messages: (folder, before, q) => call<Page>('GET', `/api/v1/folders/${folder}/messages?limit=50${before === undefined ? '' : `&before=${before}`}${q ? `&q=${encodeURIComponent(q)}` : ''}`),
    search: (q, before) => call<Page>('GET', `/api/v1/search?q=${encodeURIComponent(q)}${before === undefined ? '' : `&before=${before}`}`),
    createFolder: async (name) => {
      await call('POST', '/api/v1/folders', { name });
    },
    renameFolder: async (id, name) => {
      await call('POST', `/api/v1/folders/${id}/rename`, { name });
    },
    deleteFolder: async (id) => {
      await call('DELETE', `/api/v1/folders/${id}`);
    },
    message: (id) => call<Message>('GET', `/api/v1/messages/${id}`),
    actions: (ids, action, folder) => call('POST', '/api/v1/messages/actions', folder === undefined ? { ids, action } : { ids, action, folder }),
    emptyFolder: async (folder) => {
      await call('POST', `/api/v1/folders/${folder}/empty`);
    },
    send: (draft) => call('POST', '/api/v1/send', draft),
    saveDraft: (draft, replaces) => call('POST', '/api/v1/drafts', replaces === undefined ? draft : { ...draft, id: replaces }),
    outbox: async () => (await call<{ items: OutboxItem[] }>('GET', '/api/v1/outbox')).items,
    withdraw: async (id) => {
      await call('DELETE', `/api/v1/outbox/${id}`);
    },
    rawUrl: (id) => `/api/v1/messages/${id}/raw`,
    htmlUrl: (id) => `/api/v1/messages/${id}/html`,
    attachmentUrl: (id, n) => `/api/v1/messages/${id}/attachments/${n}`,
    appPasswords: async () => (await call<{ items: AppPassword[] }>('GET', '/api/v1/app-passwords')).items,
    createAppPassword: (label, password) => call('POST', '/api/v1/app-passwords', { label, password }),
    revokeAppPassword: async (id) => {
      await call('DELETE', `/api/v1/app-passwords/${id}`);
    },
    scripts: () => call('GET', '/api/v1/sieve'),
    script: (name) => call('GET', `/api/v1/sieve/${encodeURIComponent(name)}`),
    saveScript: async (name, body) => {
      await call('PUT', `/api/v1/sieve/${encodeURIComponent(name)}`, { body });
    },
    activateScript: async (name) => {
      await call('POST', name === null ? '/api/v1/sieve/deactivate' : `/api/v1/sieve/${encodeURIComponent(name)}/activate`);
    },
    deleteScript: async (name) => {
      await call('DELETE', `/api/v1/sieve/${encodeURIComponent(name)}`);
    },
    totpStatus: () => call('GET', '/api/v1/totp'),
    totpBegin: (password) => call('POST', '/api/v1/totp/begin', { password }),
    totpConfirm: (code) => call('POST', '/api/v1/totp/confirm', { code }),
    totpDisable: async (password, code) => {
      await call('POST', '/api/v1/totp/disable', { password, code });
    },
    settings: () => call('GET', '/api/v1/settings'),
    contacts: async (q) => (await call<{ items: Contact[] }>('GET', `/api/v1/contacts?q=${encodeURIComponent(q)}`)).items,
    events: (from, to) => call<AgendaPage>('GET', `/api/v1/events?from=${from}&to=${to}`),
    importContacts: (vcf) => call<ImportResult>('POST', '/api/v1/contacts/import', { vcf }),
    createEvent: async (e) => {
      await call('POST', '/api/v1/events', e);
    },
    changeEvent: async (e) => {
      await call('PUT', '/api/v1/events', e);
    },
    removeEvent: async (uid) => {
      await call('DELETE', `/api/v1/events?uid=${encodeURIComponent(uid)}`);
    },
    saveSettings: (signature) => call('PUT', '/api/v1/settings', { signature }),
  };
}

/**
 * The addresses of a field or of a header: entries are split at commas and semicolons that are not inside quotes or angle brackets; an entry written as `Name <address>` gives the address, any other is split
 * at white space (addresses typed one after the other).
 */
export function addressesOf(field: string): string[] {
  const entries: string[] = [];
  let entry = '';
  let quoted = false;
  let angled = false;
  for (const c of field) {
    if (c === '"') quoted = !quoted;
    else if (!quoted && c === '<') angled = true;
    else if (!quoted && c === '>') angled = false;
    if (!quoted && !angled && (c === ',' || c === ';')) {
      entries.push(entry);
      entry = '';
    } else {
      entry += c;
    }
  }
  entries.push(entry);
  return entries.flatMap((e) => {
    const inside = /<([^<>]*)>/.exec(e);
    return (inside ? [inside[1]!.trim()] : e.split(/\s+/)).filter((a) => a !== '');
  });
}

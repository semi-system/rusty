import { createEffect, createResource, createSignal, For, onCleanup, Show, type Component } from 'solid-js';
import type { Action, Api, Flags, Folder, Item, Message } from './api';
import { Compose, type Start } from './Compose';
import { filesOf } from './files';
import { forwardStart, replyStart } from './reply';
import { errorText } from './errors';
import { size, when } from './format';
import { t, type MessageKey } from './i18n';
import { Outbox } from './Outbox';
import { Agenda } from './Agenda';
import { Settings } from './Settings';
import { Icon, type IconName } from './Icon';
import { dark, toggleTheme } from './theme';

/** The outbox is not a folder of the server; it is listed next to them. */
const OUTBOX = -1;
/** Likewise the settings page. */
const SETTINGS = -2;
/** How often new mail is looked for. */
const CHECK_MS = 30000;
/** And the agenda. */
const AGENDA = -3;

const ROLE_NAMES: Record<string, MessageKey> = { inbox: 'folder.inbox', sent: 'folder.sent', drafts: 'folder.drafts', trash: 'folder.trash', spam: 'folder.spam', archive: 'folder.archive' };

/** The name of a folder: a system folder has a name of the catalogue, any other its own. */
function folderName(f: Folder): string {
  const key = ROLE_NAMES[f.role];
  return key === undefined ? f.name : t(key);
}

/** The order mail programs list the system folders in; the person's own folders follow. */
const ORDER = ['inbox', 'drafts', 'sent', 'spam', 'trash', 'archive'];

function ordered(list: Folder[]): Folder[] {
  const at = (f: Folder) => (ORDER.includes(f.role) ? ORDER.indexOf(f.role) : ORDER.length);
  return [...list].sort((a, b) => at(a) - at(b));
}

/** The name of a sender written as `Name <address>`, else the whole of it. */
const senderName = (from: string) => /^\s*"?([^"<]+?)"?\s*</.exec(from)?.[1] ?? from;

/** The letter shown beside a sender. */
const initial = (from: string) => (/[\p{L}\p{N}]/u.exec(from)?.[0] ?? '?').toUpperCase();

/** The signed-in page: the bar with the search, the toolbar, then folders, the list of the open folder and the open message (or another page) side by side, and the composer over them. */
export const Mailbox: Component<{ api: Api; address: string; onSignOut: () => void }> = (props) => {
  const [folders, { refetch: refetchFolders }] = createResource(() => props.api.folders());
  // The signature a new message starts with (the person sets it in Settings; a failure to read it only means none).
  const [signature, { refetch: refetchSignature }] = createResource(async () => {
    try {
      return (await props.api.settings()).signature;
    } catch {
      return '';
    }
  });
  const sign = () => {
    const s = signature() ?? '';
    return s === '' ? '' : `-- \n${s}\n`;
  };
  // What was written here and has not gone: waiting, scheduled or failed. Only then is there an entry for it.
  const [waiting, { refetch: refetchWaiting }] = createResource(async () => {
    try {
      return (await props.api.outbox()).filter((i) => i.state !== 'sent').length;
    } catch {
      return 0;
    }
  });
  const [current, setCurrent] = createSignal<number | null>(null);
  const [items, setItems] = createSignal<Item[]>([]);
  const [next, setNext] = createSignal<number | null>(null);
  const [opened, setOpened] = createSignal<Message | null>(null);
  const [composing, setComposing] = createSignal<Start | null>(null);
  const [notice, setNotice] = createSignal('');
  const [error, setError] = createSignal('');
  // Whether the formatted (HTML) version of the open message is shown; a message with no plain text starts with it.
  const [formatted, setFormatted] = createSignal(false);
  const [search, setSearch] = createSignal('');
  const [picked, setPicked] = createSignal(new Set<number>());
  let searchBox: HTMLInputElement | undefined;

  const guard = async (work: () => Promise<void>) => {
    setError('');
    try {
      await work();
    } catch (e) {
      setError(errorText(e));
    }
  };

  /** The first page of the open folder, of the search when there is one. */
  const open = (folder: number) =>
    guard(async () => {
      if (folder !== current()) setSearch('');
      setCurrent(folder);
      setOpened(null);
      setPicked(new Set<number>());
      if (folder === OUTBOX || folder === SETTINGS || folder === AGENDA) return;
      const page = search() === '' ? await props.api.messages(folder) : await props.api.search(search());
      // Another folder was opened while this one was being read: its answer must not be shown under that name.
      if (current() !== folder) return;
      setItems(page.items);
      setNext(page.next);
    });
  const find = (e: SubmitEvent) => {
    e.preventDefault();
    const f = current();
    if (f !== null) void open(f);
  };
  const more = () =>
    guard(async () => {
      const f = current();
      const n = next();
      if (f === null || n === null) return;
      const page = search() === '' ? await props.api.messages(f, n) : await props.api.search(search(), n);
      if (current() !== f) return;
      setItems([...items(), ...page.items]);
      setNext(page.next);
    });
  /** Looks for new mail without disturbing what is open: the counts, and what arrived at the top of the open folder. A failure here says nothing. */
  const check = async () => {
    if (document.hidden) return;
    try {
      await refetchFolders();
      await refetchWaiting();
      const f = current();
      if (f === null || f === OUTBOX || f === SETTINGS || f === AGENDA || search() !== '') return;
      const page = await props.api.messages(f);
      if (current() !== f || search() !== '') return;
      const known = new Set(items().map((i) => i.id));
      const fresh = page.items.filter((i) => !known.has(i.id));
      if (fresh.length > 0) setItems([...fresh, ...items()]);
    } catch {
      // The next look tries again.
    }
  };
  const timer = setInterval(() => void check(), CHECK_MS);
  onCleanup(() => clearInterval(timer));
  /** The button for it: the folders and the open folder are read again, without loading the page again. */
  const refresh = () =>
    guard(async () => {
      await refetchFolders();
      await refetchWaiting();
      const f = current();
      if (f !== null) await open(f);
    });
  const read = (id: number) =>
    guard(async () => {
      const m = await props.api.message(id);
      setOpened(m);
      setFormatted(m.has_html && m.text === '');
      if (!m.flags.seen) {
        await props.api.actions([id], 'read');
        setItems(items().map((i) => (i.id === id ? { ...i, flags: { ...i.flags, seen: true } } : i)));
        await refetchFolders();
      }
    });
  /** One action on messages: the list and the open message follow. */
  const apply = (ids: number[], action: Action, folder?: number) =>
    guard(async () => {
      if (ids.length === 0) return;
      await props.api.actions(ids, action, folder);
      const hit = new Set(ids);
      const m = opened();
      if (action === 'delete' || action === 'move') {
        setItems(items().filter((i) => !hit.has(i.id)));
        if (m !== null && hit.has(m.id)) setOpened(null);
      } else {
        const change = (f: Flags): Flags => ({ ...f, seen: action === 'unread' ? false : action === 'read' ? true : f.seen, flagged: action === 'flag' ? true : action === 'unflag' ? false : f.flagged });
        setItems(items().map((i) => (hit.has(i.id) ? { ...i, flags: change(i.flags) } : i)));
        if (m !== null && hit.has(m.id)) setOpened({ ...m, flags: change(m.flags) });
      }
      setPicked(new Set<number>());
      await refetchFolders();
    });
  const act = (action: Action, folder?: number) => {
    const m = opened();
    if (m !== null) void apply([m.id], action, folder);
  };
  const pick = (id: number, on: boolean) => {
    const next = new Set(picked());
    if (on) next.add(id);
    else next.delete(id);
    setPicked(next);
  };
  const role = (name: string) => (folders() ?? []).find((f) => f.role === name);
  /** The open folder when it is one the person made: only such a folder is renamed or removed. */
  const own = () => (folders() ?? []).find((f) => f.id === current() && (f.role === '' || ROLE_NAMES[f.role] === undefined));
  const newFolder = () => {
    const name = window.prompt(t('folder.newAsk'))?.trim();
    if (!name) return;
    void guard(async () => {
      await props.api.createFolder(name);
      await refetchFolders();
    });
  };
  const renameFolder = () => {
    const f = own();
    const name = f && window.prompt(t('folder.renameAsk'), f.name)?.trim();
    if (!f || !name || name === f.name) return;
    void guard(async () => {
      await props.api.renameFolder(f.id, name);
      await refetchFolders();
    });
  };
  const removeFolder = () => {
    const f = own();
    if (!f || !window.confirm(t('folder.deleteAsk', { name: f.name }))) return;
    void guard(async () => {
      await props.api.deleteFolder(f.id);
      await refetchFolders();
      const inbox = role('inbox');
      if (inbox) await open(inbox.id);
    });
  };
  /** The message beside the open one in the list. */
  const step = (by: number) => {
    const list = items();
    const at = list.findIndex((i) => i.id === opened()?.id);
    const to = list[at < 0 ? 0 : at + by];
    if (to) void read(to.id);
  };
  // Keys of a mail program, when nothing is being typed and nothing is written.
  const key = (e: KeyboardEvent) => {
    const target = e.target as HTMLElement | null;
    if (e.ctrlKey || e.metaKey || e.altKey || composing() !== null || target?.closest('input, textarea, select, [contenteditable="true"]')) return;
    const done: Record<string, () => void> = {
      c: () => write(),
      r: () => answer(false),
      a: () => answer(true),
      f: () => forward(),
      j: () => step(1),
      k: () => step(-1),
      Delete: () => act('delete'),
      '/': () => searchBox?.focus(),
    };
    const run = done[e.key];
    if (run) {
      e.preventDefault();
      run();
    }
  };
  window.addEventListener('keydown', key);
  onCleanup(() => window.removeEventListener('keydown', key));
  const write = () => setComposing({ to: '', subject: '', text: sign() === '' ? '' : `\n\n${sign()}` });
  const answer = (all: boolean) => {
    const m = opened();
    if (m !== null) setComposing(replyStart(m, props.address, sign(), all, props.api.htmlUrl(m.id)));
  };
  const forward = () => {
    const m = opened();
    if (m !== null) setComposing(forwardStart(m, sign(), props.api.htmlUrl(m.id)));
  };
  /** The composer was closed: the folder counts change, and the Drafts list when it is the one shown. */
  const composed = () =>
    guard(async () => {
      setComposing(null);
      await refetchFolders();
      const f = current();
      if (f !== null && (folders() ?? []).some((x) => x.id === f && x.role === 'drafts')) await open(f);
    });
  /** A message of the Drafts folder opens in the composer as it was saved. */
  const edit = () => {
    const m = opened();
    if (m === null) return;
    setComposing({ to: m.to, cc: m.cc, bcc: m.bcc, subject: m.subject, text: m.text, draftId: m.id, ...(m.in_reply_to ? { inReplyTo: m.in_reply_to } : {}), files: filesOf(m.id, m.attachments), ...(m.has_html ? { htmlUrl: props.api.htmlUrl(m.id) } : {}) });
  };
  const inDrafts = () => (folders() ?? []).some((f) => f.role === 'drafts' && f.id === opened()?.folder);
  const trash = () => (folders() ?? []).find((f) => f.role === 'trash');
  const emptyTrash = () =>
    guard(async () => {
      const f = trash();
      if (f === undefined || !window.confirm(t('trash.emptyAsk'))) return;
      await props.api.emptyFolder(f.id);
      await refetchFolders();
      if (current() === f.id) await open(f.id);
    });

  // The Inbox opens first.
  createEffect(() => {
    const f = folders();
    if (f !== undefined && current() === null) {
      const inbox = f.find((x) => x.role === 'inbox') ?? f[0];
      if (inbox !== undefined) void open(inbox.id);
    }
  });

  const isMail = () => current() !== OUTBOX && current() !== SETTINGS && current() !== AGENDA;
  /** What the toolbar acts on: the ticked messages, else the open one. */
  const targets = () => (picked().size > 0 ? [...picked()] : opened() === null ? [] : [opened()!.id]);
  const onTargets = (action: Action, folder?: number) => void apply(targets(), action, folder);
  const page = (id: number, icon: IconName, label: MessageKey) => (
    <button type="button" class="folder" classList={{ active: current() === id }} aria-current={current() === id ? 'page' : undefined} onClick={() => void open(id)}>
      <Icon name={icon} />
      <span class="name">{t(label)}</span>
    </button>
  );

  return (
    <div class="mailbox" classList={{ reading: opened() !== null }}>
      <header>
        <strong class="brand">
          <Icon name="mail" />
          {t('app.name')}
        </strong>
        <Show when={isMail()}>
          <form class="search" role="search" onSubmit={find}>
            <Icon name="search" />
            <input
              ref={(el) => (searchBox = el)}
              type="search"
              aria-label={t('search.label')}
              placeholder={t('search.label')}
              value={search()}
              onInput={(e) => {
                setSearch(e.currentTarget.value);
                const f = current();
                if (e.currentTarget.value === '' && f !== null) void open(f);
              }}
            />
          </form>
        </Show>
        <span class="who">
          <span class="avatar" aria-hidden="true">
            {initial(props.address)}
          </span>
          <span class="address">{props.address}</span>
        </span>
        <span class="theme" title={t('theme.dark')}>
          <Icon name="moon" />
          <button type="button" role="switch" class="switch" aria-label={t('theme.dark')} aria-checked={dark()} onClick={toggleTheme} />
        </span>
        <button type="button" class="out" onClick={props.onSignOut}>
          {t('signout')}
        </button>
      </header>
      <div class="tools">
        <button type="button" class="primary write" onClick={write}>
          <Icon name="compose" />
          {t('compose.new')}
        </button>
        <Show when={isMail()}>
          <button type="button" onClick={() => void refresh()}>
            <Icon name="refresh" />
            {t('action.refresh')}
          </button>
          <Show when={opened() !== null && picked().size === 0}>
            <div class="group">
              <Show when={inDrafts()}>
                <button type="button" class="primary" onClick={edit}>
                  <Icon name="drafts" />
                  {t('action.edit')}
                </button>
              </Show>
              <button type="button" onClick={() => answer(false)}>
                <Icon name="reply" />
                {t('action.reply')}
              </button>
              <button type="button" onClick={() => answer(true)}>
                <Icon name="replyAll" />
                {t('action.replyAll')}
              </button>
              <button type="button" onClick={forward}>
                <Icon name="forward" />
                {t('action.forward')}
              </button>
            </div>
          </Show>
          <Show when={targets().length > 0}>
            <div class="group" role="toolbar" aria-label={t('bulk.title')}>
              <Show when={picked().size > 0}>
                <span class="selected">{t('bulk.count', { count: String(picked().size) })}</span>
              </Show>
              <Show when={role('archive') && role('archive')!.id !== current()}>
                <button type="button" onClick={() => onTargets('move', role('archive')!.id)}>
                  <Icon name="archive" />
                  {t('action.archive')}
                </button>
              </Show>
              <button type="button" class="danger" onClick={() => onTargets('delete')}>
                <Icon name="trash" />
                {t(picked().size > 0 ? 'bulk.delete' : 'action.delete')}
              </button>
              <Show when={role('spam')}>
                {(spam) => (
                  <button type="button" onClick={() => onTargets('move', spam().id === current() ? role('inbox')!.id : spam().id)}>
                    <Icon name="spam" />
                    {t(spam().id === current() ? 'action.notSpam' : 'action.spam')}
                  </button>
                )}
              </Show>
            </div>
            <div class="group">
              <Show
                when={picked().size === 0 && opened()}
                fallback={
                  <>
                    <button type="button" onClick={() => onTargets('read')}>
                      <Icon name="mail" />
                      {t('action.read')}
                    </button>
                    <button type="button" onClick={() => onTargets('unread')}>
                      <Icon name="mail" />
                      {t('action.unread')}
                    </button>
                  </>
                }
              >
                {(m) => (
                  <>
                    <button type="button" onClick={() => act(m().flags.seen ? 'unread' : 'read')}>
                      <Icon name="mail" />
                      {m().flags.seen ? t('action.unread') : t('action.read')}
                    </button>
                    <button type="button" onClick={() => act(m().flags.flagged ? 'unflag' : 'flag')}>
                      <Icon name="flag" />
                      {m().flags.flagged ? t('action.unflag') : t('action.flag')}
                    </button>
                  </>
                )}
              </Show>
              <select aria-label={t(picked().size > 0 ? 'bulk.move' : 'action.move')} onChange={(e) => { const v = Number(e.currentTarget.value); e.currentTarget.value = ''; if (v > 0) onTargets('move', v); }}>
                <option value="">{t('action.move')}</option>
                <For each={ordered(folders() ?? []).filter((f) => f.id !== current())}>{(f) => <option value={f.id}>{folderName(f)}</option>}</For>
              </select>
            </div>
          </Show>
          <Show when={trash() !== undefined && trash()!.id === current()}>
            <button type="button" class="danger end" onClick={() => void emptyTrash()}>
              <Icon name="trash" />
              {t('action.emptyTrash')}
            </button>
          </Show>
        </Show>
      </div>
      <Show when={notice() !== ''}>
        <p class="notice toast" role="status">
          {notice()}
        </p>
      </Show>
      <Show when={error() !== ''}>
        <p class="error toast" role="alert">
          {error()}
        </p>
      </Show>
      <nav aria-label={t('folders')}>
        <For each={ordered(folders() ?? [])}>
          {(f) => (
            <button type="button" class="folder" classList={{ active: current() === f.id }} aria-current={current() === f.id ? 'page' : undefined} onClick={() => void open(f.id)}>
              <Icon name={ORDER.includes(f.role) ? (f.role as IconName) : 'folder'} />
              <span class="name">{folderName(f)}</span>
              <Show when={f.unseen > 0}>
                <span class="count">{f.unseen}</span>
              </Show>
            </button>
          )}
        </For>
        <Show when={(waiting() ?? 0) > 0 || current() === OUTBOX}>{page(OUTBOX, 'outbox', 'folder.outbox')}</Show>
        <button type="button" class="quiet" onClick={newFolder}>
          <Icon name="plus" />
          {t('folder.new')}
        </button>
        <Show when={own()}>
          <button type="button" class="quiet" onClick={renameFolder}>
            {t('folder.rename')}
          </button>
          <button type="button" class="quiet" onClick={removeFolder}>
            {t('folder.delete')}
          </button>
        </Show>
        <div class="apps">
          {page(AGENDA, 'calendar', 'folder.agenda')}
          {page(SETTINGS, 'settings', 'folder.settings')}
        </div>
      </nav>
      <Show when={isMail()} fallback={current() === SETTINGS ? <Settings api={props.api} onSignature={() => void refetchSignature()} /> : current() === AGENDA ? <Agenda api={props.api} /> : <Outbox api={props.api} onChange={() => void refetchWaiting()} />}>
        <section class="list" aria-label={t('folders')}>
          <Show when={items().length > 0} fallback={<p class="empty">{t(search() === '' ? 'list.empty' : 'search.none')}</p>}>
            <ul>
              <For each={items()}>
                {(i) => (
                  <li classList={{ active: opened()?.id === i.id, unread: !i.flags.seen }}>
                    <input type="checkbox" class="pick" aria-label={t('bulk.pick', { subject: i.subject })} checked={picked().has(i.id)} onChange={(e) => pick(i.id, e.currentTarget.checked)} />
                    <button type="button" class="item" classList={{ unread: !i.flags.seen, active: opened()?.id === i.id }} onClick={() => void read(i.id)}>
                      <span class="avatar" aria-hidden="true">
                        {initial(i.from)}
                      </span>
                      <span class="line">
                        <span class="from" title={i.from}>{senderName(i.from)}</span>
                        <span class="when">{when(i.date)}</span>
                      </span>
                      <span class="subject">{i.subject === '' ? t('list.nosubject') : i.subject}</span>
                      <Show when={search() !== '' && i.folder !== undefined}>
                        <span class="where">{(folders() ?? []).find((f) => f.id === i.folder)?.name}</span>
                      </Show>
                      <Show when={i.flags.flagged}>
                        <span class="flag">
                          <Icon name="flag" />
                          {t('list.flagged')}
                        </span>
                      </Show>
                    </button>
                  </li>
                )}
              </For>
            </ul>
          </Show>
          {/* Also under an empty list: a search or a folder with wide gaps goes on further back. */}
          <Show when={next() !== null}>
            <button type="button" class="quiet" onClick={() => void more()}>
              {t('list.more')}
            </button>
          </Show>
        </section>
        <article class="reader">
          <Show
            when={opened()}
            fallback={
              <div class="empty">
                <Icon name="mail" />
                <p>{t('message.select')}</p>
              </div>
            }
          >
            {(m) => (
              <>
                <button type="button" class="quiet back" onClick={() => setOpened(null)}>
                  {t('message.back')}
                </button>
                <h2>{m().subject === '' ? t('list.nosubject') : m().subject}</h2>
                <div class="sender">
                  <span class="avatar" aria-hidden="true">
                    {initial(m().from)}
                  </span>
                  <dl>
                    <dt>{t('message.from')}</dt>
                    <dd>{m().from}</dd>
                    <dt>{t('message.to')}</dt>
                    <dd>{m().to}</dd>
                    <Show when={m().cc !== ''}>
                      <dt>{t('message.cc')}</dt>
                      <dd>{m().cc}</dd>
                    </Show>
                  </dl>
                  <div class="extra">
                    <span class="when">{when(m().date)}</span>
                    <button type="button" class="quiet" onClick={() => window.print()}>
                      <Icon name="print" />
                      {t('action.print')}
                    </button>
                    <a href={props.api.rawUrl(m().id)} download="">
                      <Icon name="download" />
                      {t('message.original')}
                    </a>
                  </div>
                </div>
                <Show when={m().attachments.length > 0}>
                  <h3>{t('message.attachments')}</h3>
                  <ul class="attachments">
                    <For each={m().attachments}>
                      {(a, n) => (
                        <li>
                          <Icon name="clip" />
                          <a href={props.api.attachmentUrl(m().id, n())} download="">
                            {a.name ?? a.content_type}
                          </a>
                          <span class="when">{size(a.size)}</span>
                        </li>
                      )}
                    </For>
                  </ul>
                </Show>
                <Show when={m().has_html}>
                  <button type="button" class="quiet" onClick={() => setFormatted(!formatted())}>
                    {formatted() ? t('message.showText') : t('message.showHtml')}
                  </button>
                </Show>
                <Show when={formatted() && m().has_html} fallback={<pre class="text">{m().text}</pre>}>
                  <p class="note">{t('message.remoteBlocked')}</p>
                  <iframe class="formatted" title={t('message.htmlTitle')} sandbox="allow-popups allow-popups-to-escape-sandbox" referrerpolicy="no-referrer" src={props.api.htmlUrl(m().id)} />
                </Show>
                <Show when={m().text_truncated}>
                  <p class="note">{t('message.truncated')}</p>
                </Show>
              </>
            )}
          </Show>
        </article>
      </Show>
      <Show when={composing()}>
        {(start) => (
          <div class="overlay">
            <Compose
              api={props.api}
              from={props.address}
              start={start()}
              onClose={() => void composed()}
              onSent={(scheduled) => {
                setComposing(null);
                // Seen again once the sender has had time to take it: it is listed only if it has not gone.
                void refetchWaiting();
                setTimeout(() => void check(), 6000);
                setNotice(t(scheduled ? 'compose.scheduled' : 'compose.queued'));
                setTimeout(() => setNotice(''), 6000);
              }}
            />
          </div>
        )}
      </Show>
    </div>
  );
};

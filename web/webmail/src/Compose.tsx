import { createEffect, createSignal, For, onCleanup, onMount, Show, type Component } from 'solid-js';
import { addressesOf, type Api, type Contact } from './api';
import { Editor } from './Editor';
import { fromText, pictures, placed, quoted, toBlocks, toText, type Block } from './rich';
import { likelyRefused, MAX_FILE_BYTES, MAX_FILES, readFile, type Draftfile } from './files';
import { size } from './format';
import { errorText } from './errors';
import { t } from './i18n';

/** What the form starts with (a new message is all empty; a reply names the sender, the subject and the message it answers; a draft brings everything back). */
export interface Start {
  to: string;
  subject: string;
  text: string;
  cc?: string;
  bcc?: string;
  inReplyTo?: string;
  /** Where the formatted form of a draft is read from. */
  htmlUrl?: string;
  /** For an answer or a forward of a formatted message: the lines above it, and whether it is quoted. */
  above?: { text: string; quote: boolean };
  /** The files the message starts with. */
  files?: Draftfile[];
  /** The draft being edited, if any. */
  draftId?: number;
}

/** Whether a quote or an angle bracket of the text is still open: a comma there is part of a name. */
function open(value: string): boolean {
  return (value.split('"').length - 1) % 2 === 1 || value.lastIndexOf('<') > value.lastIndexOf('>');
}

/**
 * The recipients of one line as separate chips, with the text being typed after them. A comma, a semicolon, Enter, a space after an address or leaving the field makes a chip; Backspace in the empty field takes the
 * last one off. The contacts of the person are offered while they type (two characters or more, after a short pause). The value is the chips and the typed text joined by commas.
 */
const AddressField: Component<{ api: Api; name: string; label: string; value: string; onValue: (v: string) => void }> = (props) => {
  const [chips, setChips] = createSignal(addressesOf(props.value));
  const [typed, setTyped] = createSignal('');
  const [items, setItems] = createSignal<Contact[]>([]);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let latest = 0;
  let input: HTMLInputElement | undefined;
  onCleanup(() => clearTimeout(timer));
  const ask = (value: string) => {
    clearTimeout(timer);
    const q = value.trim();
    const mine = ++latest;
    if (q.length < 2) {
      setItems([]);
      return;
    }
    timer = setTimeout(() => {
      props.api.contacts(q).then(
        (found) => {
          if (mine === latest) setItems(found);
        },
        () => {
          if (mine === latest) setItems([]);
        },
      );
    }, 200);
  };
  const set = (list: string[], text: string) => {
    setChips([...new Set(list)]);
    setTyped(text);
    if (input) input.value = text;
    props.onValue([...chips(), ...(text === '' ? [] : [text])].join(', '));
  };
  const type = (value: string) => {
    const done = /[,;]\s*$/.test(value) || /^\s*[^\s<>"]+@[^\s<>"]+\s$/.test(value);
    if (!open(value) && done) {
      set([...chips(), ...addressesOf(value)], '');
      ask('');
      return;
    }
    // Several pasted at once: all but the last are done.
    const cut = Math.max(value.lastIndexOf(','), value.lastIndexOf(';'));
    const head = cut < 0 ? '' : value.slice(0, cut);
    const split = cut >= 0 && !open(head);
    const rest = split ? value.slice(cut + 1).trimStart() : value;
    set(split ? [...chips(), ...addressesOf(head)] : chips(), rest);
    ask(rest);
  };
  const finish = () => {
    if (typed().trim() === '') return;
    set([...chips(), ...addressesOf(typed())], '');
    ask('');
  };
  const pick = (c: Contact) => {
    set([...chips(), c.email], '');
    ask('');
    input?.focus();
  };
  return (
    <div
      class="field"
      onFocusOut={(e) => {
        // Moving to a suggestion keeps what is typed: the suggestion replaces it.
        if (!(e.relatedTarget instanceof Node && e.currentTarget.contains(e.relatedTarget))) finish();
      }}
    >
      <div class="chips" onClick={() => input?.focus()}>
        <span class="label" aria-hidden="true">
          {props.label}
        </span>
        <For each={chips()}>
          {(address) => (
            <span class="chip" classList={{ bad: !address.includes('@') }}>
              <span class="initial" aria-hidden="true">
                {address.charAt(0).toUpperCase()}
              </span>
              <span class="address">{address}</span>
              <button type="button" aria-label={t('compose.removeFile', { name: address })} onClick={() => set(chips().filter((x) => x !== address), typed())}>
                ✕
              </button>
            </span>
          )}
        </For>
        <input
          ref={(el) => (input = el)}
          name={props.name}
          aria-label={props.label}
          autocomplete="off"
          onInput={(e) => type(e.currentTarget.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.isComposing) {
              e.preventDefault();
              finish();
            } else if (e.key === 'Backspace' && typed() === '' && chips().length > 0) {
              e.preventDefault();
              set(chips().slice(0, -1), '');
            }
          }}
        />
      </div>
      <Show when={items().length > 0}>
        <ul class="suggestions" aria-label={t('compose.suggestions')}>
          <For each={items()}>
            {(c) => (
              <li>
                <button type="button" onClick={() => pick(c)}>
                  {c.name} &lt;{c.email}&gt;
                </button>
              </li>
            )}
          </For>
        </ul>
      </Show>
    </div>
  );
};

/** How long after the last change the draft is saved by itself. */
const AUTOSAVE_MS = 3000;
// shortcut: every save writes the whole message again on the server, files included, so with files it waits longer; a draft store of parts would be the way if that is still too much.
const AUTOSAVE_FILES_MS = 30000;
/** Whether the person writes with formatting: their choice is remembered by the browser. */
const RICH_KEY = 'rusty.webmail.rich';
const remembered = (): boolean => {
  try {
    return localStorage.getItem(RICH_KEY) === '1';
  } catch {
    return false;
  }
};

export const Compose: Component<{ api: Api; from: string; start: Start; onClose: () => void; onSent: (scheduled: boolean) => void }> = (props) => {
  const [scheduling, setScheduling] = createSignal(false);
  const [at, setAt] = createSignal('');
  const [to, setTo] = createSignal(props.start.to);
  const [cc, setCc] = createSignal(props.start.cc ?? '');
  const [bcc, setBcc] = createSignal(props.start.bcc ?? '');
  const [subject, setSubject] = createSignal(props.start.subject);
  const [text, setText] = createSignal(props.start.text);
  const [busy, setBusy] = createSignal(false);
  const [sending, setSending] = createSignal(false);
  const [error, setError] = createSignal('');
  const [draftId, setDraftId] = createSignal<number | undefined>(props.start.draftId);
  const [saved, setSaved] = createSignal(false);
  const [files, setFiles] = createSignal<Draftfile[]>(props.start.files ?? []);
  const [over, setOver] = createSignal(false);
  // Where each picture of the text is shown from.
  const sources = new Map<number, string>();
  // Formatting on: `blocks` is the message and `text` its plain half.
  const [rich, setRich] = createSignal(remembered() || props.start.htmlUrl !== undefined);
  const [blocks, setBlocks] = createSignal<Block[]>(fromText(props.start.text));
  // The editor is made again when what it starts with is replaced.
  const [content, setContent] = createSignal({ blocks: blocks() });
  const edit = (next: Block[]) => {
    setBlocks(next);
    setText(toText(next));
  };
  const toggle = () => {
    const on = !rich();
    if (on) {
      const next = fromText(text());
      setBlocks(next);
      setContent({ blocks: next });
    }
    setRich(on);
    try {
      localStorage.setItem(RICH_KEY, on ? '1' : '0');
    } catch {
      // No storage: the choice lasts for this message.
    }
  };
  const written = () => ({
    to: addressesOf(to()),
    cc: addressesOf(cc()),
    bcc: addressesOf(bcc()),
    subject: subject(),
    text: text(),
    ...(props.start.inReplyTo ? { in_reply_to: props.start.inReplyTo } : {}),
  });
  /** The message as the server takes it. */
  /** The files that go: the pictures the text shows first (the order they are read back in), then the others. */
  const going = () => {
    const used = rich() ? pictures(blocks()) : new Set<number>();
    return [...files().filter((f) => f.inline && used.has(f.key)), ...files().filter((f) => !f.inline)];
  };
  const fields = (list: Draftfile[] = going()) => ({
    ...written(),
    ...(rich() ? { rich: placed(blocks(), new Map(list.map((f, part) => [f.key, part]))) } : {}),
    ...(list.length === 0 ? {} : { attachments: list.map((f) => f.ref) }),
  });
  /** What tells whether the form changed: the files by their keys, so that a file the server now keeps is the same file. */
  const mark = () => JSON.stringify([written(), files().map((f) => f.key), rich() ? blocks() : null]);
  // What the form held when it was opened or last saved: only something else is worth saving.
  let opened = mark();
  let kept = opened;
  let timer: ReturnType<typeof setTimeout> | undefined;
  // Saves run one after the other, so each one replaces the draft the one before it made.
  let saving: Promise<void> = Promise.resolve();
  const keep = (): Promise<void> => {
    clearTimeout(timer);
    const run = saving.then(async () => {
      const list = going();
      const now = mark();
      const made = await props.api.saveDraft(fields(list), draftId());
      setDraftId(made.id);
      // The new draft has the files, in the order sent: they are named from it from now on (the draft they came from is gone).
      const place = new Map(list.map((f, part) => [f.key, part]));
      setFiles((all) =>
        all.filter((f) => !f.inline || place.has(f.key)).map((f) => {
          const part = place.get(f.key);
          return part === undefined ? f : { ...f, ref: { message: made.id, part } };
        }),
      );
      kept = now;
      setSaved(true);
    });
    saving = run.catch(() => undefined);
    return run;
  };
  createEffect(() => {
    const current = mark();
    clearTimeout(timer);
    if (current === kept) return;
    setSaved(false);
    // A save that fails here (an address half typed) says nothing: the next change tries again, and Save and Close report it.
    timer = setTimeout(() => void keep().catch(() => undefined), files().length > 0 ? AUTOSAVE_FILES_MS : AUTOSAVE_MS);
  });
  onCleanup(() => clearTimeout(timer));
  // Closing or reloading the tab with something not saved yet is asked about by the browser.
  const unsaved = (e: BeforeUnloadEvent) => {
    if (mark() !== kept) e.preventDefault();
  };
  window.addEventListener('beforeunload', unsaved);
  onCleanup(() => window.removeEventListener('beforeunload', unsaved));

  // A formatted draft, and the formatted message that is answered or forwarded, are read into blocks (never put into the page as markup).
  onMount(async () => {
    if (props.start.htmlUrl === undefined) return;
    try {
      const res = await fetch(props.start.htmlUrl, { credentials: 'same-origin' });
      if (!res.ok || mark() !== opened) return;
      const body = new DOMParser().parseFromString(await res.text(), 'text/html').body;
      // A picture of the message that is a file here too (a draft, a forward) stays in its place.
      body.querySelectorAll('img[data-part]').forEach((img) => {
        const file = files()[Number(img.getAttribute('data-part'))];
        if (file) {
          img.setAttribute('data-key', String(file.key));
          sources.set(file.key, img.getAttribute('src') ?? '');
        }
      });
      const read = toBlocks(body);
      const shown = pictures(read);
      setFiles((all) => all.map((f) => (shown.has(f.key) ? { ...f, inline: true } : f)));
      const above = props.start.above;
      const next = above === undefined ? read : [...fromText(above.text), ...(above.quote ? [quoted(read)] : read)];
      edit(next);
      setContent({ blocks: next });
      setRich(true);
      opened = kept = mark();
    } catch {
      // The plain text stays.
    }
  });

  /** A picture for the text: a file of the message like the others, within the same limits. */
  const addPicture = async (file: File) => {
    const before = files().length;
    await attach([file], true);
    const added = files()[before];
    if (!added || !('data' in added.ref)) return null;
    const src = `data:${added.ref.content_type};base64,${added.ref.data}`;
    sources.set(added.key, src);
    return { key: added.key, src };
  };

  /** Adds the files picked or dropped, as many as the limits allow. */
  const attach = async (picked: FileList | File[] | null | undefined, inline = false) => {
    setError('');
    for (const file of Array.from(picked ?? [])) {
      const total = files().reduce((n, f) => n + f.size, 0) + file.size;
      if (files().length >= MAX_FILES || total > MAX_FILE_BYTES) {
        setError(t('compose.filesTooLarge', { size: size(MAX_FILE_BYTES), count: String(MAX_FILES) }));
        return;
      }
      try {
        const read = await readFile(file);
        setFiles((all) => [...all, inline ? { ...read, inline } : read]);
      } catch {
        setError(t('compose.fileUnreadable', { name: file.name }));
        return;
      }
    }
  };

  const work = async (what: () => Promise<void>) => {
    setBusy(true);
    setError('');
    try {
      await what();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  const send = (sendAt?: number) => {
    clearTimeout(timer);
    void work(async () => {
      await saving;
      const id = draftId();
      setSending(true);
      try {
        await props.api.send({ ...fields(), ...(id === undefined ? {} : { draft_id: id }), ...(sendAt === undefined ? {} : { send_at: sendAt }) });
      } finally {
        setSending(false);
      }
      props.onSent(sendAt !== undefined);
    });
  };
const submit = (e: SubmitEvent) => {    e.preventDefault();    send();  };  const schedule = () => {    const time = new Date(at()).getTime();    if (!(time > Date.now())) {      setError(t('compose.schedulePast'));      return;    }    send(Math.floor(time / 1000));  };
  /** Closes and keeps what was written as a draft; a draft that cannot be saved keeps the form open with the reason. */
  const close = () =>
    work(async () => {
      clearTimeout(timer);
      await saving;
      if (mark() !== kept) await keep();
      props.onClose();
    });
  /** Closes and throws the message away; asked first when there is something to lose. */
  const discard = () => {
    const changed = mark() !== opened;
    if ((changed || draftId() !== undefined) && !window.confirm(t('compose.confirmDiscard'))) return;
    clearTimeout(timer);
    void work(async () => {
      await saving;
      const id = draftId();
      if (id !== undefined) await props.api.actions([id], 'delete');
      props.onClose();
    });
  };
  const [copies, setCopies] = createSignal(cc() !== '' || bcc() !== '');
  const [wide, setWide] = createSignal(false);
  return (
    <form
      class="compose"
      classList={{ wide: wide(), dropping: over() }}
      aria-label={t('compose.title')}
      onSubmit={submit}
      onDragOver={(e) => {
        if (e.dataTransfer?.types.includes('Files')) {
          e.preventDefault();
          setOver(true);
        }
      }}
      onDragLeave={() => setOver(false)}
      onDrop={(e) => {
        e.preventDefault();
        setOver(false);
        void attach(e.dataTransfer?.files);
      }}
    >
      <header class="compose-head">
        <h2>{t('compose.title')}</h2>
        <button type="button" class="icon" aria-pressed={wide()} aria-label={t('compose.wide')} title={t('compose.wide')} onClick={() => setWide(!wide())}>
          ⤢
        </button>
        <button type="button" class="icon" disabled={busy()} aria-label={t('compose.close')} title={t('compose.close')} onClick={() => void close()}>
          ✕
        </button>
      </header>
      <p class="line-field from">
        <span>{t('compose.from')}</span>
        <output>{props.from}</output>
      </p>
      <div class="to-line">
        <AddressField api={props.api} name="to" label={t('compose.to')} value={to()} onValue={setTo} />
        <Show when={!copies()}>
          <button type="button" class="quiet" onClick={() => setCopies(true)}>
            {t('compose.copies')}
          </button>
        </Show>
      </div>
      <Show when={copies()}>
        <AddressField api={props.api} name="cc" label={t('compose.cc')} value={cc()} onValue={setCc} />
        <AddressField api={props.api} name="bcc" label={t('compose.bcc')} value={bcc()} onValue={setBcc} />
      </Show>
      <label class="line-field">
        <span>{t('compose.subject')}</span>
        <input name="subject" value={subject()} onInput={(e) => setSubject(e.currentTarget.value)} />
      </label>
      <Show when={rich()} fallback={<textarea class="body" name="text" rows="14" aria-label={t('compose.text')} value={text()} onInput={(e) => setText(e.currentTarget.value)} />}>
        <Show when={content()} keyed>
          {(c) => <Editor start={c.blocks} onChange={edit} source={(key) => sources.get(key)} onPicture={addPicture} />}
        </Show>
      </Show>
      <Show when={files().some((f) => !f.inline)}>
        <ul class="files" aria-label={t('message.attachments')}>
          <For each={files().filter((f) => !f.inline)}>
            {(f) => (
              <li>
                <span class="name">{f.name}</span>
                <span class="when">{size(f.size)}</span>
                <button type="button" class="icon" aria-label={t('compose.removeFile', { name: f.name })} onClick={() => setFiles((all) => all.filter((x) => x.key !== f.key))}>
                  ✕
                </button>
              </li>
            )}
          </For>
        </ul>
      </Show>
      <Show when={files().some(likelyRefused)}>
        <p class="error" role="status">
          {t('compose.riskyFiles', { names: files().filter(likelyRefused).map((f) => f.name).join(', ') })}
        </p>
      </Show>
      <Show when={error() !== ''}>
        <p class="error" role="alert">
          {error()}
        </p>
      </Show>
      <Show when={saved()}>
        <p class="note" role="status">
          {t('compose.saved')}
        </p>
      </Show>
      <Show when={scheduling()}>
        <div class="row schedule">
          <label>
            <span>{t('compose.scheduleAt')}</span>
            <input type="datetime-local" value={at()} onInput={(e) => setAt(e.currentTarget.value)} />
          </label>
          <button type="button" disabled={busy() || at() === ''} onClick={schedule}>
            {t('compose.scheduleSend')}
          </button>
        </div>
      </Show>
      <div class="toolbar">
        <button type="submit" class="primary" disabled={busy()}>
          {sending() ? t('compose.sending') : t('compose.send')}
        </button>
        <button type="button" class="icon" disabled={busy()} aria-label={t('compose.schedule')} title={t('compose.schedule')} aria-expanded={scheduling()} onClick={() => setScheduling(!scheduling())}>
          ⏰
        </button>
        <button type="button" disabled={busy()} onClick={() => void work(keep)}>
          {t('compose.save')}
        </button>
        <label class="attach">
          <span>📎 {t('compose.attach')}</span>
          <input
            type="file"
            multiple
            onChange={(e) => {
              const input = e.currentTarget;
              void attach(input.files).then(() => (input.value = ''));
            }}
          />
        </label>
        <button type="button" aria-pressed={rich()} title={t('compose.formatting')} onClick={toggle}>
          {t('compose.formattingFace')}
        </button>
        <span class="spacer" />
        <button type="button" class="danger" disabled={busy()} onClick={discard}>
          {t('compose.cancel')}
        </button>
      </div>
    </form>
  );
};

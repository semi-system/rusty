import { createEffect, createSignal, For, onCleanup, Show, type Component } from 'solid-js';
import { addressesOf, type Api, type Contact } from './api';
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
  /** Said above the form (what the message does not carry). */
  warning?: string;
  /** The draft being edited, if any. */
  draftId?: number;
}

/** The part of an address field the person is typing now: what follows the last comma or semicolon. */
function lastPart(value: string): string {
  return value.split(/[,;]/).pop()?.trim() ?? '';
}

/** An address field that offers the contacts of the person while they type (two characters or more, after a short pause). A suggestion puts its address in place of the part being typed. */
const AddressField: Component<{ api: Api; name: string; label: string; value: string; onValue: (v: string) => void }> = (props) => {
  const [items, setItems] = createSignal<Contact[]>([]);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let latest = 0;
  onCleanup(() => clearTimeout(timer));
  const ask = (value: string) => {
    clearTimeout(timer);
    const q = lastPart(value);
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
  const pick = (c: Contact) => {
    const cut = Math.max(props.value.lastIndexOf(','), props.value.lastIndexOf(';')) + 1;
    const head = props.value.slice(0, cut).trimEnd();
    props.onValue(`${head === '' ? '' : `${head} `}${c.email}, `);
    latest++;
    setItems([]);
  };
  return (
    <div class="field">
      <label>
        <span>{props.label}</span>
        <input
          name={props.name}
          autocomplete="off"
          value={props.value}
          onInput={(e) => {
            props.onValue(e.currentTarget.value);
            ask(e.currentTarget.value);
          }}
        />
      </label>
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

export const Compose: Component<{ api: Api; from: string; start: Start; onClose: () => void; onSent: () => void }> = (props) => {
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
  const fields = () => ({
    to: addressesOf(to()),
    cc: addressesOf(cc()),
    bcc: addressesOf(bcc()),
    subject: subject(),
    text: text(),
    ...(props.start.inReplyTo ? { in_reply_to: props.start.inReplyTo } : {}),
  });
  // What the form held when it was opened or last saved: only something else is worth saving.
  const opened = JSON.stringify(fields());
  let kept = opened;
  let timer: ReturnType<typeof setTimeout> | undefined;
  // Saves run one after the other, so each one replaces the draft the one before it made.
  let saving: Promise<void> = Promise.resolve();
  const keep = (): Promise<void> => {
    clearTimeout(timer);
    const run = saving.then(async () => {
      const now = fields();
      const text = JSON.stringify(now);
      const made = await props.api.saveDraft(now, draftId());
      setDraftId(made.id);
      kept = text;
      setSaved(true);
    });
    saving = run.catch(() => undefined);
    return run;
  };
  createEffect(() => {
    const current = JSON.stringify(fields());
    clearTimeout(timer);
    if (current === kept) return;
    setSaved(false);
    // A save that fails here (an address half typed) says nothing: the next change tries again, and Save and Close report it.
    timer = setTimeout(() => void keep().catch(() => undefined), AUTOSAVE_MS);
  });
  onCleanup(() => clearTimeout(timer));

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
  const submit = (e: SubmitEvent) => {
    e.preventDefault();
    clearTimeout(timer);
    void work(async () => {
      await saving;
      const id = draftId();
      setSending(true);
      try {
        await props.api.send({ ...fields(), ...(id === undefined ? {} : { draft_id: id }) });
      } finally {
        setSending(false);
      }
      props.onSent();
    });
  };
  /** Closes and keeps what was written as a draft; a draft that cannot be saved keeps the form open with the reason. */
  const close = () =>
    work(async () => {
      clearTimeout(timer);
      await saving;
      if (JSON.stringify(fields()) !== kept) await keep();
      props.onClose();
    });
  /** Closes and throws the message away; asked first when there is something to lose. */
  const discard = () => {
    const changed = JSON.stringify(fields()) !== opened;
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
    <form class="compose" classList={{ wide: wide() }} aria-label={t('compose.title')} onSubmit={submit}>
      <header class="compose-head">
        <h2>{t('compose.title')}</h2>
        <button type="button" class="icon" aria-pressed={wide()} aria-label={t('compose.wide')} title={t('compose.wide')} onClick={() => setWide(!wide())}>
          ⤢
        </button>
        <button type="button" class="icon" disabled={busy()} aria-label={t('compose.close')} title={t('compose.close')} onClick={() => void close()}>
          ✕
        </button>
      </header>
      <Show when={props.start.warning}>
        <p class="note">{props.start.warning}</p>
      </Show>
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
      <textarea class="body" name="text" rows="14" aria-label={t('compose.text')} value={text()} onInput={(e) => setText(e.currentTarget.value)} />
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
      <div class="toolbar">
        <button type="submit" class="primary" disabled={busy()}>
          {sending() ? t('compose.sending') : t('compose.send')}
        </button>
        <button type="button" disabled={busy()} onClick={() => void work(keep)}>
          {t('compose.save')}
        </button>
        <span class="spacer" />
        <button type="button" class="danger" disabled={busy()} onClick={discard}>
          {t('compose.cancel')}
        </button>
      </div>
    </form>
  );
};

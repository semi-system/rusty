import { createResource, createSignal, For, Show, type Component } from 'solid-js';
import type { Api, AgendaItem, EditEvent } from './api';
import { errorText } from './errors';
import { dayHeading, eventClock, eventDay } from './format';
import { t } from './i18n';

const DAYS = 14;

/** The UTC seconds of a day and an hour of the reader's own clock (`2030-05-06`, `09:30`). */
function localSecs(day: string, clock: string): number {
  return Math.floor(new Date(`${day}T${clock}`).getTime() / 1000);
}

/** One event of the list, with its Edit and Remove: an event of a series is shown and is not changed from here, and the time of an event with a zone is not either (its title and place are). */
const Row: Component<{ api: Api; item: AgendaItem; onChanged: () => void }> = (props) => {
  const e = () => props.item;
  const [mode, setMode] = createSignal<'view' | 'edit' | 'confirm'>('view');
  const [summary, setSummary] = createSignal(e().summary);
  const [place, setPlace] = createSignal(e().location);
  const [day, setDay] = createSignal(eventDay(e()));
  const [from, setFrom] = createSignal(eventClock(e()));
  const [until, setUntil] = createSignal(eventClock({ start: e().end, utc: e().utc, all_day: false }));
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal('');
  const timeIsEditable = () => e().utc || e().all_day;
  const open = () => {
    setSummary(e().summary);
    setPlace(e().location);
    setDay(eventDay(e()));
    setFrom(eventClock(e()));
    setUntil(eventClock({ start: e().end, utc: e().utc, all_day: false }));
    setError('');
    setMode('edit');
  };
  const run = async (work: () => Promise<void>) => {
    setBusy(true);
    setError('');
    try {
      await work();
      setMode('view');
      props.onChanged();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  const save = (ev: SubmitEvent) => {
    ev.preventDefault();
    // Only what the person changed is sent: a time that was not touched is not written again (an event that lasts several days keeps its length).
    const change: EditEvent = { uid: e().uid };
    if (summary().trim() !== e().summary) change.summary = summary();
    if (place().trim() !== e().location) change.location = place();
    if (timeIsEditable()) {
      if (e().all_day) {
        if (day() !== eventDay(e())) {
          const start = Math.floor(Date.parse(`${day()}T00:00:00Z`) / 1000);
          Object.assign(change, { start, end: start + (e().end - e().start), all_day: true });
        }
      } else if (day() !== eventDay(e()) || from() !== eventClock(e()) || until() !== eventClock({ start: e().end, utc: true, all_day: false })) {
        Object.assign(change, { start: localSecs(day(), from()), end: localSecs(day(), until()), all_day: false });
      }
    }
    if (Object.keys(change).length === 1) {
      setMode('view');
      return;
    }
    void run(() => props.api.changeEvent(change));
  };
  return (
    <li>
      <Show
        when={mode() === 'edit'}
        fallback={
          <>
            <span class="clock">{e().all_day ? t('agenda.allday') : eventClock(e())}</span>
            <strong>{e().summary}</strong>
            <Show when={e().location !== ''}>
              <span class="where">{e().location}</span>
            </Show>
            <Show when={!e().utc && !e().all_day && e().tzid !== null}>
              <span class="zone">{e().tzid}</span>
            </Show>
            <Show when={e().unexpanded}>
              <span class="note">{t('agenda.repeats')}</span>
            </Show>
            <Show when={e().recurring} fallback={
              <span class="actions">
                <button type="button" disabled={busy()} onClick={open}>
                  {t('agenda.edit')}
                </button>
                <button type="button" class="quiet" disabled={busy()} onClick={() => setMode('confirm')}>
                  {t('agenda.delete')}
                </button>
              </span>
            }>
              <span class="note">{t('agenda.seriesNote')}</span>
            </Show>
            <Show when={mode() === 'confirm'}>
              <div class="confirm" role="alert">
                <span>{t('agenda.deleteAsk', { title: e().summary })}</span>
                <button type="button" class="danger" disabled={busy()} onClick={() => void run(() => props.api.removeEvent(e().uid))}>
                  {t('agenda.deleteYes')}
                </button>
                <button type="button" disabled={busy()} onClick={() => setMode('view')}>
                  {t('agenda.cancel')}
                </button>
              </div>
            </Show>
          </>
        }
      >
        <form class="add-event" aria-label={t('agenda.editTitle', { title: e().summary })} onSubmit={save}>
          <label>
            <span>{t('agenda.what')}</span>
            <input name="summary" maxlength="200" required value={summary()} onInput={(ev) => setSummary(ev.currentTarget.value)} />
          </label>
          <label>
            <span>{t('agenda.where')}</span>
            <input name="location" maxlength="200" value={place()} onInput={(ev) => setPlace(ev.currentTarget.value)} />
          </label>
          <Show when={timeIsEditable()} fallback={<p class="note">{t('agenda.zoneNote')}</p>}>
            <label>
              <span>{t('agenda.date')}</span>
              <input name="day" type="date" required value={day()} onInput={(ev) => setDay(ev.currentTarget.value)} />
            </label>
            <Show when={!e().all_day}>
              <label>
                <span>{t('agenda.from')}</span>
                <input name="from" type="time" required value={from()} onInput={(ev) => setFrom(ev.currentTarget.value)} />
              </label>
              <label>
                <span>{t('agenda.until')}</span>
                <input name="until" type="time" required value={until()} onInput={(ev) => setUntil(ev.currentTarget.value)} />
              </label>
            </Show>
          </Show>
          <Show when={error() !== ''}>
            <p class="error" role="alert">
              {error()}
            </p>
          </Show>
          <div class="row">
            <button type="submit" class="primary" disabled={busy()}>
              {t('agenda.saveChange')}
            </button>
            <button type="button" disabled={busy()} onClick={() => setMode('view')}>
              {t('agenda.cancel')}
            </button>
          </div>
        </form>
      </Show>
      <Show when={mode() !== 'edit' && error() !== ''}>
        <p class="error" role="alert">
          {error()}
        </p>
      </Show>
    </li>
  );
};

/** The events of the next two weeks, by day, with the means to add one and to change or remove a single one. Events are kept through a calendar program or phone as well (CalDAV); a change here leaves everything the form does not show as the program that made the event wrote it. */
export const Agenda: Component<{ api: Api }> = (props) => {
  const [agenda, { refetch }] = createResource(() => {
    const start = new Date();
    start.setHours(0, 0, 0, 0);
    const from = Math.floor(start.getTime() / 1000);
    return props.api.events(from, from + DAYS * 86400);
  });
  const [summary, setSummary] = createSignal('');
  const [place, setPlace] = createSignal('');
  const [day, setDay] = createSignal('');
  const [from, setFrom] = createSignal('09:00');
  const [until, setUntil] = createSignal('10:00');
  const [wholeDay, setWholeDay] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal('');
  const add = async (e: SubmitEvent) => {
    e.preventDefault();
    setError('');
    if (day() === '') {
      setError(t('error.invalid'));
      return;
    }
    // A whole-day event is the UTC midnights around its date; any other is the reader's clock turned into UTC.
    const midnight = Math.floor(Date.parse(`${day()}T00:00:00Z`) / 1000);
    const [start, end] = wholeDay() ? [midnight, midnight + 86400] : [localSecs(day(), from()), localSecs(day(), until())];
    setBusy(true);
    try {
      await props.api.createEvent({ summary: summary(), location: place(), start, end, all_day: wholeDay() });
      setSummary('');
      setPlace('');
      await refetch();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  const days = () => {
    const by = new Map<string, AgendaItem[]>();
    for (const e of agenda()?.items ?? []) {
      const d = eventDay(e);
      by.set(d, [...(by.get(d) ?? []), e]);
    }
    return [...by.entries()].sort(([a], [b]) => (a < b ? -1 : 1));
  };
  return (
    <section class="agenda" aria-label={t('agenda.title')}>
      <h2>{t('agenda.title')}</h2>
      <Show when={!agenda.error} fallback={<p class="error">{errorText(agenda.error)}</p>}>
        <Show when={days().length > 0} fallback={<p class="empty">{t('agenda.empty')}</p>}>
          <For each={days()}>
            {([d, events]) => (
              <div class="day">
                <h3>{dayHeading(d)}</h3>
                <ul>
                  <For each={events}>{(e) => <Row api={props.api} item={e} onChanged={() => void refetch()} />}</For>
                </ul>
              </div>
            )}
          </For>
        </Show>
        <Show when={agenda()?.truncated}>
          <p class="note">{t('agenda.more')}</p>
        </Show>
      </Show>
      <h3>{t('agenda.add')}</h3>
      <form class="add-event" onSubmit={add}>
        <label>
          <span>{t('agenda.what')}</span>
          <input name="summary" maxlength="200" required value={summary()} onInput={(e) => setSummary(e.currentTarget.value)} />
        </label>
        <label>
          <span>{t('agenda.where')}</span>
          <input name="location" maxlength="200" value={place()} onInput={(e) => setPlace(e.currentTarget.value)} />
        </label>
        <label>
          <span>{t('agenda.date')}</span>
          <input name="day" type="date" required value={day()} onInput={(e) => setDay(e.currentTarget.value)} />
        </label>
        <label>
          <input name="whole" type="checkbox" checked={wholeDay()} onChange={(e) => setWholeDay(e.currentTarget.checked)} />
          <span>{t('agenda.wholeDay')}</span>
        </label>
        <Show when={!wholeDay()}>
          <label>
            <span>{t('agenda.from')}</span>
            <input name="from" type="time" required value={from()} onInput={(e) => setFrom(e.currentTarget.value)} />
          </label>
          <label>
            <span>{t('agenda.until')}</span>
            <input name="until" type="time" required value={until()} onInput={(e) => setUntil(e.currentTarget.value)} />
          </label>
        </Show>
        <Show when={error() !== ''}>
          <p class="error" role="alert">
            {error()}
          </p>
        </Show>
        <button type="submit" class="primary" disabled={busy()}>
          {t('agenda.save')}
        </button>
      </form>
    </section>
  );
};

<script lang="ts">
  import { onMount } from 'svelte';
  import type { App } from '../lib/app.svelte';
  import type { ErrorLine, Me, SystemLine } from '../api/types';
  import Badge from '../lib/Badge.svelte';
  import ErrorNote from '../lib/ErrorNote.svelte';
  import PageHead from '../lib/PageHead.svelte';
  import { labelled } from '../lib/stack';
  import { t, tFor } from '../i18n';

  let { app, me }: { app: App; me: Me } = $props();

  const when = (s: number): string => new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'medium' }).format(new Date(s * 1000));

  let items = $state<ErrorLine[]>([]);
  let next = $state<number | null>(null);
  let system = $state<SystemLine[]>([]);
  let domain = $state('');
  let event = $state('');
  let days = $state('7');
  let q = $state('');
  let loaded = $state(false);
  let error = $state<unknown>(null);

  async function load(before?: number): Promise<void> {
    error = null;
    try {
      const page = await app.client.errors({ domain, event, q, days: Number(days), before });
      items = before === undefined ? page.items : [...items, ...page.items];
      if (before === undefined) system = page.system;
      next = page.next;
    } catch (e) {
      error = e;
    }
    loaded = true;
  }

  onMount(() => void load());
</script>

<main id="content" tabindex="-1">
  <PageHead title={t('errors.title')} lede={t('errors.lede')} />
  {#if error !== null}<ErrorNote {error} />{/if}
  <form class="field-row" onsubmit={(e) => { e.preventDefault(); void load(); }}>
    {#if me.scope === 'platform'}
      <label>{t('audit.domain')}<input bind:value={domain} name="domain" type="search" autocapitalize="none" spellcheck="false" /></label>
    {/if}
    <label>
      {t('errors.kind')}
      <select bind:value={event} name="event" onchange={() => void load()}>
        <option value="">{t('queue.all')}</option>
        {#each ['deferred', 'bounced', 'expired'] as e (e)}<option value={e}>{tFor('queue.event.', e, 'queue.event.bounced')}</option>{/each}
      </select>
    </label>
    <label>
      {t('errors.period')}
      <select bind:value={days} name="days" onchange={() => void load()}>
        <option value="1">{t('errors.day')}</option>
        <option value="7">{t('errors.week')}</option>
        <option value="30">{t('errors.month')}</option>
      </select>
    </label>
    <label>{t('queue.traceSearch')}<input bind:value={q} name="q" type="search" autocapitalize="none" spellcheck="false" /></label>
    <button type="submit" class="secondary">{t('queue.find')}</button>
  </form>
  {#if system.length > 0}
    <h2>{t('errors.system')}</h2>
    <div class="table-wrap">
      <table use:labelled aria-label={t('errors.system')}>
        <thead>
          <tr>
            <th scope="col">{t('audit.col.when')}</th>
            <th scope="col">{t('errors.what')}</th>
            <th scope="col">{t('queue.reason')}</th>
          </tr>
        </thead>
        <tbody>
          {#each system as s (s.id)}
            <tr>
              <td>{when(s.at)}<br /><span class="muted">{s.domain ?? t('errors.platform')}</span></td>
              <th scope="row">{tFor('errors.source.', s.source, 'errors.system')}</th>
              <td>{s.detail}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    <h2>{t('errors.mail')}</h2>
  {/if}
  {#if !loaded}
    <p class="muted" role="status">{t('app.loading')}</p>
  {:else if items.length === 0}
    <div class="empty"><p>{t('errors.empty')}</p></div>
  {:else}
    <div class="table-wrap">
      <table use:labelled aria-label={t('errors.title')}>
        <thead>
          <tr>
            <th scope="col">{t('audit.col.when')}</th>
            <th scope="col">{t('errors.message')}</th>
            <th scope="col">{t('queue.event')}</th>
            <th scope="col">{t('queue.reason')}</th>
          </tr>
        </thead>
        <tbody>
          {#each items as l (l.id)}
            <tr>
              <td>{when(l.at)}<br /><span class="muted">{l.domain}</span></td>
              <th scope="row">{l.recipient}<br /><span class="muted">{t('queue.from', { sender: l.sender })} · {l.direction === 'in' ? t('errors.incoming') : t('errors.outgoing')}</span></th>
              <td><Badge tone={l.event === 'deferred' ? 'warn' : 'danger'}>{tFor('queue.event.', l.event, 'queue.event.bounced')}</Badge></td>
              <td>{[l.status, l.detail].filter(Boolean).join(' ')}{#if l.remote}<br /><span class="muted">{l.remote}</span>{/if}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    {#if next !== null}
      <p><button type="button" class="secondary" onclick={() => load(next ?? undefined)}>{t('common.loadMore')}</button></p>
    {/if}
  {/if}
</main>

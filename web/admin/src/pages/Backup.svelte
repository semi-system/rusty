<script lang="ts">
  import Badge from '../lib/Badge.svelte';
  import { onMount } from 'svelte';
  import type { App } from '../lib/app.svelte';
  import type { DomainBackup } from '../api/types';
  import DomainShell from '../lib/DomainShell.svelte';
  import ErrorNote from '../lib/ErrorNote.svelte';
  import { bytes } from '../lib/bytes';
  import { t, tFor } from '../i18n';

  let { app, name }: { app: App; name: string } = $props();

  const INTERVALS = [24, 72, 168, 336, 720];
  const HOURS = Array.from({ length: 24 }, (_, h) => h);

  let backup = $state<DomainBackup | null>(null);
  let loaded = $state(false);
  let error = $state<unknown>(null);
  let notice = $state<string | null>(null);
  let busy = $state(false);

  let endpoint = $state('');
  let region = $state('');
  let bucket = $state('');
  let prefix = $state('rusty-backup');
  let pathStyle = $state(false);
  let interval = $state(168);
  let startHour = $state(3);
  let keep = $state(2);
  let accessKey = $state('');
  let secretKey = $state('');

  const keysSet = $derived(backup !== null && backup.access_key_set && backup.secret_key_set);
  const checked = $derived(backup !== null && backup.check_status === 'ok');

  function show(b: DomainBackup): void {
    backup = b;
    const s = b.settings;
    if (s !== null) {
      endpoint = s.endpoint;
      region = s.region;
      bucket = s.bucket;
      prefix = s.prefix;
      pathStyle = s.path_style;
      interval = s.interval_hours;
      startHour = s.start_hour;
      keep = s.keep;
    }
    accessKey = '';
    secretKey = '';
  }

  async function load(): Promise<void> {
    try {
      show(await app.client.domainBackup(name));
      error = null;
    } catch (e) {
      error = e;
    }
    loaded = true;
  }

  onMount(() => {
    void load();
  });

  async function guarded(work: () => Promise<void>): Promise<void> {
    busy = true;
    error = null;
    notice = null;
    try {
      await work();
    } catch (e) {
      error = e;
    } finally {
      busy = false;
    }
  }

  const save = (e: SubmitEvent): Promise<void> => {
    e.preventDefault();
    return guarded(async () => {
      const keys = accessKey !== '' || secretKey !== '' ? { access_key: accessKey, secret_key: secretKey } : {};
      show(await app.client.putDomainBackup(name, { endpoint: endpoint.trim(), region: region.trim(), bucket: bucket.trim(), prefix: prefix.trim(), path_style: pathStyle, interval_hours: Number(interval), start_hour: Number(startHour), keep: Number(keep), ...keys }));
      notice = t('backup.saved');
    });
  };

  const check = (): Promise<void> =>
    guarded(async () => {
      await app.client.checkDomainBackup(name);
      notice = t('backup.checkQueued');
    });

  const runNow = (): Promise<void> =>
    guarded(async () => {
      await app.client.runDomainBackup(name);
      notice = t('backup.runQueued');
    });

  const turn = (enabled: boolean): Promise<void> =>
    guarded(async () => {
      show(await app.client.switchDomainBackup(name, enabled));
      notice = enabled ? t('backup.turnedOn') : t('backup.turnedOff');
    });

  const when = (s: number): string => new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' }).format(new Date(s * 1000));
</script>

<main id="content" tabindex="-1">
  <DomainShell {name}>
    <div class="section-head">
      <h2>{t('backup.title', { domain: name })}</h2>
      <p>{t('backup.lede')}</p>
    </div>
    <p class="muted">{t('backup.intro')}</p>
    {#if backup !== null && !backup.platform_enabled}<p class="alert warn" role="status">{t('backup.platformOff')}</p>{/if}
    {#if notice !== null}<p class="alert ok" role="status">{notice}</p>{/if}
    {#if error !== null}<ErrorNote {error} />{/if}

    {#if !loaded}
      <p class="muted" role="status">{t('app.loading')}</p>
    {:else}
      <section class="panel" aria-labelledby="backup-state">
        <h2 id="backup-state">{t('backup.state')}</h2>
        <ul class="checklist">
          <li><Badge tone={backup?.enabled ? 'ok' : 'neutral'}>{backup?.enabled ? t('backup.on') : t('backup.off')}</Badge></li>
          {#if backup?.configured}
            <li>
              <span class="muted">{t('backup.lastCheck')}:</span>
              {#if backup.check_status === 'unchecked' || backup.checked_at === null}
                <Badge>{t('backup.neverChecked')}</Badge>
              {:else}
                <Badge tone={backup.check_status === 'ok' ? 'ok' : 'danger'}>{tFor('storage.check.', backup.check_status, 'storage.check.unknown')}</Badge>
                <span class="muted">({when(backup.checked_at)})</span>
              {/if}
            </li>
            <li><Badge tone={keysSet ? 'ok' : 'warn'}>{keysSet ? t('storage.keysSet') : t('storage.keysNotSet')}</Badge></li>
            {#if backup.enabled && backup.next_run_at !== null}<li>{t('backup.nextRun', { when: when(backup.next_run_at) })}</li>{/if}
            {#if backup.last_state !== 'never'}
              <li>
                <span class="muted">{t('backup.lastRun')}:</span>
                <Badge tone={backup.last_state === 'ok' ? 'ok' : 'danger'}>{backup.last_state === 'ok' ? t('backup.run.ok') : tFor('backup.word.', backup.last_word, 'backup.word.failed')}</Badge>
              </li>
            {/if}
          {/if}
        </ul>
        {#if backup?.configured}
          <div class="form-actions">
            <button type="button" onclick={check} disabled={busy}>{t('backup.check')}</button>
            {#if backup.enabled}
              <button type="button" onclick={runNow} disabled={busy}>{t('backup.runNow')}</button>
              <button type="button" class="secondary" onclick={() => turn(false)} disabled={busy}>{t('backup.turnOff')}</button>
            {:else}
              <button type="button" class="primary" onclick={() => turn(true)} disabled={busy || !checked}>{t('backup.turnOn')}</button>
            {/if}
            <button type="button" class="secondary" onclick={load}>{t('dns.reload')}</button>
          </div>
          {#if !backup.enabled && !checked}<p class="hint">{t('backup.needCheck')}</p>{/if}
        {/if}
      </section>

      <section class="panel" aria-labelledby="backup-settings">
        <h2 id="backup-settings">{t('backup.settings')}</h2>
        <form onsubmit={save} aria-label={t('backup.settings')}>
          <div class="form-grid">
            <label>
              {t('storage.endpoint')}
              <input bind:value={endpoint} name="endpoint" type="text" autocapitalize="none" spellcheck="false" required />
            </label>
            <label>
              {t('storage.region')}
              <input bind:value={region} name="region" type="text" autocapitalize="none" spellcheck="false" required />
            </label>
            <label>
              {t('storage.bucket')}
              <input bind:value={bucket} name="bucket" type="text" autocapitalize="none" spellcheck="false" required />
            </label>
            <label>
              {t('storage.prefix')}
              <input bind:value={prefix} name="prefix" type="text" autocapitalize="none" spellcheck="false" />
            </label>
            <label class="check"><input bind:checked={pathStyle} name="path_style" type="checkbox" /> {t('storage.pathStyle')}</label>
            <label>
              {t('backup.interval')}
              <select bind:value={interval} name="interval_hours">
                {#each INTERVALS as h (h)}<option value={h}>{tFor('backup.interval.', String(h), 'backup.interval.168')}</option>{/each}
              </select>
            </label>
            <label>
              {t('backup.startHour')}
              <select bind:value={startHour} name="start_hour">
                {#each HOURS as h (h)}<option value={h}>{String(h).padStart(2, '0') + ':00'}</option>{/each}
              </select>
            </label>
            <label>
              {t('backup.keep')}
              <input bind:value={keep} name="keep" type="number" min="1" max="30" required />
            </label>
            <label>
              {t('storage.accessKey')}
              <input bind:value={accessKey} name="access_key" type="text" autocomplete="off" autocapitalize="none" spellcheck="false" required={!keysSet} placeholder={keysSet ? t('backup.keepKeys') : ''} />
            </label>
            <label>
              {t('storage.secretKey')}
              <input bind:value={secretKey} name="secret_key" type="password" autocomplete="new-password" required={!keysSet} placeholder={keysSet ? t('backup.keepKeys') : ''} />
            </label>
          </div>
          <p class="hint">{t('backup.keysNote')}</p>
          <div class="form-actions"><button type="submit" class="primary" disabled={busy}>{busy ? t('common.saving') : t('common.save')}</button></div>
        </form>
      </section>

      {#if backup !== null && backup.runs.length > 0}
        <section class="panel" aria-labelledby="backup-runs">
          <h2 id="backup-runs">{t('backup.runs')}</h2>
          <ul class="plain" aria-label={t('backup.runs')}>
            {#each backup.runs as r, i (i)}
              <li>
                {when(r.started_at)}
                <Badge tone={r.state === 'ok' ? 'ok' : r.state === 'running' ? 'neutral' : 'danger'}>{r.state === 'ok' ? t('backup.run.ok') : r.state === 'running' ? t('backup.run.running') : tFor('backup.word.', r.word, 'backup.word.failed')}</Badge>
                <span class="muted">{t('backup.runSize', { accounts: r.accounts, messages: r.messages, size: bytes(r.bytes) })}</span>
              </li>
            {/each}
          </ul>
        </section>
      {/if}
    {/if}
  </DomainShell>
</main>

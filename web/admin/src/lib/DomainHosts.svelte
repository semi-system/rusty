<script lang="ts">
  import { onMount } from 'svelte';
  import type { App } from './app.svelte';
  import type { DomainHosts } from '../api/types';
  import Badge from './Badge.svelte';
  import ErrorNote from './ErrorNote.svelte';
  import { t, tFor } from '../i18n';

  let { app, name }: { app: App; name: string } = $props();

  let data = $state<DomainHosts | null>(null);
  let error = $state<unknown>(null);
  let busy = $state(false);
  let saved = $state(false);
  let mail = $state('');
  let admin = $state('');

  const platform = $derived(app.view.kind === 'in' && app.view.me.scope === 'platform');

  const rows = $derived(data === null ? [] : [{ kind: 'mail', h: data.mail }, { kind: 'admin', h: data.admin }]);

  function show(d: DomainHosts): void {
    data = d;
    mail = d.mail?.host ?? '';
    admin = d.admin?.host ?? '';
  }

  onMount(() => {
    void app.client.domainHosts(name).then(show, (e: unknown) => (error = e));
  });

  async function save(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    busy = true;
    error = null;
    saved = false;
    try {
      // Both fields are sent: an empty one removes that host.
      show(await app.client.setDomainHosts(name, { mail_host: mail.trim(), admin_host: admin.trim() }));
      saved = true;
    } catch (err) {
      error = err;
    } finally {
      busy = false;
    }
  }
</script>

<section aria-labelledby="hosts-title">
  <h3 id="hosts-title">{t('hosts.title')}</h3>
  <p class="muted">{t('hosts.intro')}</p>
  {#if error !== null}<ErrorNote {error} />{/if}
  {#if saved}<p class="alert ok" role="status">{t('hosts.saved')}</p>{/if}
  {#if data !== null}
    {#if platform}
      <form onsubmit={save} aria-label={t('hosts.title')}>
        <div class="field-row">
          <label>{t('hosts.mail')}<input bind:value={mail} name="mail_host" type="text" autocapitalize="none" spellcheck="false" placeholder={'mail.' + name} /></label>
          <label>{t('hosts.admin')}<input bind:value={admin} name="admin_host" type="text" autocapitalize="none" spellcheck="false" placeholder={'admin.' + name} /></label>
          <button type="submit" class="primary" disabled={busy}>{t('hosts.save')}</button>
        </div>
      </form>
    {/if}
    <ul class="plain" aria-label={t('hosts.title')}>
      {#each rows as { kind, h } (kind)}
        <li>
          <strong>{t(kind === 'mail' ? 'hosts.mail' : 'hosts.admin')}</strong>
          {#if h === null}<span class="muted">{t('hosts.none')}</span>{:else}<code>{h.host}</code> <Badge tone={h.state === 'ready' ? 'ok' : 'warn'}>{tFor('hosts.state.', h.state, 'hosts.state.pending')}</Badge>{/if}
        </li>
      {/each}
    </ul>
  {/if}
</section>

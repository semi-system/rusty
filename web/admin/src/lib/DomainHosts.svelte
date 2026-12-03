<script lang="ts">
  import { onMount } from 'svelte';
  import type { App } from './app.svelte';
  import type { DomainHost, DomainHosts } from '../api/types';
  import Badge from './Badge.svelte';
  import ErrorNote from './ErrorNote.svelte';
  import { t, tFor } from '../i18n';

  let { app, name }: { app: App; name: string } = $props();

  let data = $state<DomainHosts | null>(null);
  let error = $state<unknown>(null);
  let busy = $state(false);
  let saved = $state(false);
  let notice = $state<string | null>(null);
  let mail = $state('');
  let admin = $state('');
  // The form to upload a certificate is open for one kind at a time.
  let uploading = $state<'mail' | 'admin' | null>(null);
  let certificate = $state('');
  let privateKey = $state('');

  const platform = $derived(app.view.kind === 'in' && app.view.me.scope === 'platform');

  const rows = $derived(
    data === null
      ? []
      : ([
          { kind: 'mail' as const, h: data.mail },
          { kind: 'admin' as const, h: data.admin },
        ] satisfies { kind: 'mail' | 'admin'; h: DomainHost | null }[]),
  );

  const day = (s: number): string => new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' }).format(new Date(s * 1000));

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
    notice = null;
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

  function openUpload(kind: 'mail' | 'admin'): void {
    uploading = kind;
    certificate = '';
    privateKey = '';
    error = null;
    notice = null;
  }

  async function upload(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    if (uploading === null) return;
    busy = true;
    error = null;
    notice = null;
    try {
      show(await app.client.putHostCertificate(name, uploading, { certificate: certificate.trim(), private_key: privateKey.trim() }));
      uploading = null;
      certificate = '';
      privateKey = '';
      notice = t('hosts.cert.saved');
    } catch (err) {
      error = err;
    } finally {
      busy = false;
    }
  }

  async function remove(kind: 'mail' | 'admin'): Promise<void> {
    busy = true;
    error = null;
    notice = null;
    try {
      show(await app.client.deleteHostCertificate(name, kind));
      notice = t('hosts.cert.removed');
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
  {#if notice !== null}<p class="alert ok" role="status">{notice}</p>{/if}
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
          {#if h === null}
            <span class="muted">{t('hosts.none')}</span>
          {:else}
            <code>{h.host}</code> <Badge tone={h.state === 'ready' ? 'ok' : 'warn'}>{tFor('hosts.state.', h.state, 'hosts.state.pending')}</Badge>
            <p class="muted">
              {#if h.cert_source === 'uploaded' && h.cert_not_after !== null}
                {t('hosts.cert.uploaded', { date: day(h.cert_not_after) })}
              {:else if h.cert_source === 'acme' && h.cert_not_after !== null}
                {t('hosts.cert.acme', { date: day(h.cert_not_after) })}
              {:else}
                {t('hosts.cert.none')}
              {/if}
            </p>
            <div class="form-actions">
              <button type="button" class="secondary" disabled={busy} onclick={() => openUpload(kind)}>{h.cert_source === 'uploaded' ? t('hosts.cert.replace') : t('hosts.cert.upload')}</button>
              {#if h.cert_source === 'uploaded'}
                <button type="button" class="secondary" disabled={busy} onclick={() => remove(kind)}>{t('hosts.cert.remove')}</button>
              {/if}
            </div>
            {#if uploading === kind}
              <form onsubmit={upload} aria-label={t('hosts.cert.upload')}>
                <label>
                  {t('hosts.cert.certificate')}
                  <textarea bind:value={certificate} name="certificate" rows="8" required autocapitalize="none" spellcheck="false" placeholder={t("hosts.cert.certificateHint")}></textarea>
                </label>
                <label>
                  {t('hosts.cert.key')}
                  <textarea bind:value={privateKey} name="private_key" rows="6" required autocomplete="off" autocapitalize="none" spellcheck="false" placeholder={t("hosts.cert.keyHint")}></textarea>
                </label>
                <div class="form-actions">
                  <button type="submit" class="primary" disabled={busy}>{t('hosts.cert.save')}</button>
                  <button type="button" class="secondary" disabled={busy} onclick={() => (uploading = null)}>{t('hosts.cert.cancel')}</button>
                </div>
              </form>
            {/if}
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</section>

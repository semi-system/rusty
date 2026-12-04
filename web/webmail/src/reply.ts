/** What the composer starts with when a message is answered or passed on. */
import { addressesOf, type Message } from './api';
import type { Start } from './Compose';
import { t } from './i18n';

const prefixed = (subject: string, prefix: string): string => (subject.toLowerCase().startsWith(prefix.trim().toLowerCase()) ? subject : prefix + subject);

const quoted = (text: string): string =>
  text
    .split('\n')
    .map((l) => `> ${l}`)
    .join('\n');

/**
 * The answer to `m`, written by `me`. A message `me` sent is answered to the people it went to. With `all`, everybody else who received it is copied; no address appears twice and `me` is never added.
 */
export function replyStart(m: Message, me: string, signature: string, all: boolean): Start {
  const mine = (a: string) => a.toLowerCase() === me.toLowerCase();
  const sender = addressesOf(m.from);
  const sentByMe = sender.length > 0 && sender.every(mine);
  const seen = new Set<string>();
  const once = (list: string[]) =>
    list.filter((a) => {
      const k = a.toLowerCase();
      if (seen.has(k)) return false;
      seen.add(k);
      return true;
    });
  const to = once(sentByMe ? addressesOf(m.to) : sender);
  const others = (list: string) => once(addressesOf(list).filter((a) => !mine(a)));
  const cc = all ? [...(sentByMe ? [] : others(m.to)), ...others(m.cc)] : [];
  return {
    to: to.join(', '),
    ...(cc.length > 0 ? { cc: cc.join(', ') } : {}),
    subject: prefixed(m.subject, t('compose.replyPrefix')),
    text: `\n\n${signature}\n${t('compose.quote', { from: m.from })}\n${quoted(m.text)}\n`,
    inReplyTo: m.message_id,
  };
}

/** `m` passed on: its heading lines and its text under what the person writes. The attachments do not go along yet, and the composer says so. */
export function forwardStart(m: Message, signature: string): Start {
  const head = [t('compose.forwarded'), `${t('message.from')}: ${m.from}`, `${t('message.to')}: ${m.to}`, ...(m.cc === '' ? [] : [`${t('message.cc')}: ${m.cc}`]), `${t('compose.subject')}: ${m.subject}`];
  return {
    to: '',
    subject: prefixed(m.subject, t('compose.forwardPrefix')),
    text: `\n\n${signature}\n${head.join('\n')}\n\n${m.text}\n`,
    ...(m.attachments.length > 0 ? { warning: t('compose.noAttachments') } : {}),
  };
}

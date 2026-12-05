import { describe, expect, it } from 'vitest';
import { addressesOf, type Message } from './api';
import { forwardStart, replyStart } from './reply';

const m: Message = {
  id: 2,
  folder: 1,
  date: 0,
  size: 1,
  flags: { seen: true, flagged: false, answered: false, draft: false },
  from: '"Lovelace, Ada" <ada@one.test>',
  to: 'Alice <alice@one.test>, bob@one.test',
  cc: 'ADA@one.test; carol@one.test',
  bcc: '',
  subject: 'Lunch',
  message_id: '<m1@one.test>',
  text: 'Noon?',
  text_truncated: false,
  html_only: false,
  has_html: false,
  attachments: [],
};

describe('addresses', () => {
  it('takes the address out of a name, whatever the name holds', () => {
    expect(addressesOf('"Lovelace, Ada" <ada@one.test>, Nguyễn Văn <v@x.test>; a@b.c d@e.f,')).toEqual(['ada@one.test', 'v@x.test', 'a@b.c', 'd@e.f']);
    expect(addressesOf('  ')).toEqual([]);
  });
});

describe('answering and forwarding', () => {
  it('replies to the sender alone, or to everybody once and never to oneself', () => {
    expect(replyStart(m, 'alice@one.test', '', false)).toMatchObject({ to: 'ada@one.test', subject: 'Re: Lunch', inReplyTo: '<m1@one.test>' });
    expect(replyStart(m, 'alice@one.test', '', false).cc).toBeUndefined();
    expect(replyStart(m, 'Alice@One.test', '', true)).toMatchObject({ to: 'ada@one.test', cc: 'bob@one.test, carol@one.test' });
  });

  it('answers a message of one’s own to the people it went to', () => {
    const own = { ...m, from: 'alice@one.test', to: 'bob@one.test', cc: 'carol@one.test', subject: 'Re: Lunch' };
    expect(replyStart(own, 'alice@one.test', '', true)).toMatchObject({ to: 'bob@one.test', cc: 'carol@one.test', subject: 'Re: Lunch' });
  });

  it('forwards with the heading lines, the text and the attachments', () => {
    const f = forwardStart(m, '');
    expect(f).toMatchObject({ to: '', subject: 'Fwd: Lunch' });
    expect(f.text).toContain('From: "Lovelace, Ada" <ada@one.test>');
    expect(f.text).toContain('Noon?');
    expect(f.inReplyTo).toBeUndefined();
    expect(f.files).toBeUndefined();
    expect(forwardStart({ ...m, attachments: [{ name: 'a.pdf', content_type: 'application/pdf', size: 1 }] }, '').files).toMatchObject([{ name: 'a.pdf', ref: { message: 2, part: 0 } }]);
  });
});

describe('Reply-To', () => {
  it('an answer goes where the message asks, and a piece without an address is not a recipient', () => {
    const m = { from: 'Doe, John <j@x.test>', to: 'me@x.test', cc: '', subject: 's', text: 't', message_id: '<1@x>', has_html: false, attachments: [] } as never;
    expect(replyStart(m, 'me@x.test', '', false).to).toBe('j@x.test');
    expect(replyStart({ ...(m as object), reply_to: 'list@x.test' } as never, 'me@x.test', '', false).to).toBe('list@x.test');
  });
});

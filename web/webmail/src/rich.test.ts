import { describe, expect, it } from 'vitest';
import { fill, fromText, linkOf, pictures, placed, quoted, toBlocks, toText, type Block } from './rich';

const read = (html: string): Block[] => {
  const el = document.createElement('div');
  el.innerHTML = html;
  return toBlocks(el);
};

describe('the formatting of a message', () => {
  it('reads what an editor makes into lines, lists and quotes', () => {
    expect(read('one<div><b>two</b> <i>x</i></div><div><br></div><div>four<br></div><ul><li>a</li><li><u>b</u></li></ul><blockquote><div>q</div></blockquote>')).toEqual([
      { t: 'p', lines: [[{ s: 'one' }], [{ s: 'two', b: true }, { s: ' ' }, { s: 'x', i: true }], [], [{ s: 'four' }]] },
      { t: 'ul', lines: [[{ s: 'a' }], [{ s: 'b', u: true }]] },
      { t: 'quote', lines: [[{ s: 'q' }]] },
    ]);
  });

  it('keeps no script, no style and no link that is not the web or mail', () => {
    expect(read('<script>x()</script><style>a{}</style><a href="javascript:x()">no</a> <a href="https://one.test/">yes</a><img src=x onerror=y>')).toEqual([{ t: 'p', lines: [[{ s: 'no' }, { s: ' ' }, { s: 'yes', href: 'https://one.test/' }]] }]);
    expect([linkOf('one.test/a'), linkOf('a@one.test'), linkOf('javascript:x()'), linkOf('a b'), linkOf('')]).toEqual(['https://one.test/a', 'mailto:a@one.test', null, null, null]);
  });

  it('gives the plain half, and fills an editor that reads back the same', () => {
    const blocks: Block[] = [
      { t: 'p', lines: [[{ s: 'Hi ' }, { s: 'here', href: 'https://one.test/', b: true }], []] },
      { t: 'ol', lines: [[{ s: 'a' }], [{ s: 'b' }]] },
    ];
    expect(toText(blocks)).toBe('Hi here <https://one.test/>\n\n1. a\n2. b');
    const el = document.createElement('div');
    fill(el, blocks);
    expect(toBlocks(el)).toEqual(blocks);
    expect(toText(fromText('a\n\nb'))).toBe('a\n\nb');
  });
});

describe('pictures and quotations', () => {
  it('keeps only the pictures the composer put there, and names each by the place of its file', () => {
    const blocks = read('<div>a<img data-key="7" src="data:x"><img src="https://tracker.test/p.gif"></div>');
    expect(blocks).toEqual([{ t: 'p', lines: [[{ s: 'a' }, { s: '', img: 7 }]] }]);
    expect([...pictures(blocks)]).toEqual([7]);
    expect(placed(blocks, new Map([[7, 0]]))[0]!.lines[0]![1]).toEqual({ s: '', img: 0 });
    expect(placed(blocks, new Map())[0]!.lines[0]).toEqual([{ s: 'a' }]);
  });

  it('quotes a formatted message keeping its formatting', () => {
    expect(quoted(read('<div><b>Noon?</b></div><ul><li>x</li></ul><img data-key="1">'))).toEqual({ t: 'quote', lines: [[{ s: 'Noon?', b: true }], [{ s: '• ' }, { s: 'x' }], []] });
  });
});

/**
 * The formatting of a composed message: what the editor holds is read into blocks of lines of runs, and only that goes to the server (which writes the HTML itself). An editor is only ever filled by building
 * elements and text nodes from blocks, never from markup.
 */
export interface Run {
  s: string;
  b?: boolean;
  i?: boolean;
  u?: boolean;
  href?: string;
  /** A picture: the key of its file in the composer (the server is told the place of the file). */
  img?: number;
}
export interface Block {
  t: 'p' | 'quote' | 'ul' | 'ol';
  lines: Run[][];
}

type Style = Omit<Run, 's'>;

const SAFE_LINK = /^(https?:\/\/|mailto:)[^\s]+$/i;

/** A link as typed: an address gets `mailto:`, a name without a scheme `https://`; anything else is no link. */
export function linkOf(typed: string): string | null {
  const v = typed.trim();
  if (v === '') return null;
  const full = /^[a-z][a-z0-9+.-]*:/i.test(v) ? v : v.includes('@') && !v.includes('/') ? `mailto:${v}` : `https://${v}`;
  return SAFE_LINK.test(full) ? full : null;
}

const SKIPPED = new Set(['script', 'style', 'template', 'head', 'meta', 'base', 'title']);

function styled(el: Element, style: Style): Style {
  const tag = el.tagName.toLowerCase();
  const out = { ...style };
  if (tag === 'b' || tag === 'strong') out.b = true;
  if (tag === 'i' || tag === 'em') out.i = true;
  if (tag === 'u') out.u = true;
  if (tag === 'a') {
    const href = el.getAttribute('href') ?? '';
    if (SAFE_LINK.test(href)) out.href = href;
  }
  return out;
}

/** The lines under `node`; a `div`, a paragraph or a list item is a line of its own, a `br` ends one. */
function linesOf(node: Node, style: Style = {}): Run[][] {
  const lines: Run[][] = [];
  let open = false;
  const line = (): Run[] => {
    if (!open) lines.push([]);
    open = true;
    return lines[lines.length - 1]!;
  };
  const walk = (n: Node, s: Style) => {
    if (n.nodeType === 3) {
      const text = (n.textContent ?? '').replace(/[\r\n]+/g, ' ');
      if (text !== '') line().push({ s: text, ...s });
      return;
    }
    if (!(n instanceof Element)) return;
    const tag = n.tagName.toLowerCase();
    if (SKIPPED.has(tag)) return;
    if (tag === 'img') {
      // Only a picture the composer put there (it knows its file); any other is left out.
      const key = n.getAttribute('data-key');
      if (key !== null) line().push({ s: '', img: Number(key) });
      return;
    }
    if (tag === 'br') {
      line();
      open = false;
      return;
    }
    const block = tag === 'div' || tag === 'p' || tag === 'li';
    if (block) open = false;
    const inner = styled(n, s);
    n.childNodes.forEach((c) => walk(c, inner));
    if (block) open = false;
  };
  node.childNodes.forEach((c) => walk(c, style));
  return lines;
}

export function toBlocks(root: Node): Block[] {
  const blocks: Block[] = [];
  let loose: Node[] = [];
  const flush = () => {
    if (loose.length === 0) return;
    // In the document of the quoted message, not the live one: nothing in it loads or runs.
    const holder = (root.ownerDocument ?? document).createElement('div');
    loose.forEach((n) => holder.appendChild(n.cloneNode(true)));
    loose = [];
    const lines = linesOf(holder);
    if (lines.length === 0) return;
    const last = blocks[blocks.length - 1];
    if (last?.t === 'p') last.lines.push(...lines);
    else blocks.push({ t: 'p', lines });
  };
  root.childNodes.forEach((n) => {
    const tag = n instanceof Element ? n.tagName.toLowerCase() : '';
    if (tag === 'ul' || tag === 'ol' || tag === 'blockquote') {
      flush();
      const lines = linesOf(n);
      if (lines.length > 0) blocks.push({ t: tag === 'blockquote' ? 'quote' : tag, lines });
    } else if (tag === 'div' && (n as Element).querySelector('ul,ol,blockquote')) {
      // The editor may wrap a list in a div of its own.
      flush();
      blocks.push(...toBlocks(n));
    } else {
      loose.push(n);
    }
  });
  flush();
  return blocks;
}

/** The plain half of the message. */
export function toText(blocks: Block[]): string {
  return blocks
    .map((b) =>
      b.lines
        .map((runs, n) => {
          const text = runs.map((r) => (r.href && r.href !== r.s && r.href !== `mailto:${r.s}` ? `${r.s} <${r.href}>` : r.s)).join('');
          return b.t === 'quote' ? `> ${text}` : b.t === 'ul' ? `- ${text}` : b.t === 'ol' ? `${n + 1}. ${text}` : text;
        })
        .join('\n'),
    )
    .join('\n');
}

/** The plain text as blocks, a line each. */
export function fromText(text: string): Block[] {
  return text === '' ? [] : [{ t: 'p', lines: text.split('\n').map((s) => (s === '' ? [] : [{ s }])) }];
}

function runNode(r: Run, src: (key: number) => string | undefined): Node {
  if (r.img !== undefined) {
    const img = document.createElement('img');
    img.setAttribute('data-key', String(r.img));
    img.setAttribute('src', src(r.img) ?? '');
    img.setAttribute('alt', '');
    return img;
  }
  let node: Node = document.createTextNode(r.s);
  const wrap = (tag: string): HTMLElement => {
    const el = document.createElement(tag);
    el.appendChild(node);
    node = el;
    return el;
  };
  if (r.u) wrap('u');
  if (r.i) wrap('i');
  if (r.b) wrap('b');
  if (r.href && SAFE_LINK.test(r.href)) wrap('a').setAttribute('href', r.href);
  return node;
}

export function fill(editor: Element, blocks: Block[], src: (key: number) => string | undefined = () => undefined): void {
  editor.replaceChildren();
  for (const b of blocks) {
    const list = b.t === 'ul' || b.t === 'ol' ? document.createElement(b.t) : null;
    const quote = b.t === 'quote' ? document.createElement('blockquote') : null;
    for (const runs of b.lines) {
      const line = document.createElement(list ? 'li' : 'div');
      line.append(...(runs.length > 0 ? runs.map((r) => runNode(r, src)) : [document.createElement('br')]));
      (list ?? quote ?? editor).appendChild(line);
    }
    if (list) editor.appendChild(list);
    if (quote) editor.appendChild(quote);
  }
}

/** `blocks` as one quotation: what was a list keeps its marks as text, and the pictures stay behind. */
export function quoted(blocks: Block[]): Block {
  return {
    t: 'quote',
    lines: blocks.flatMap((b) =>
      b.lines.map((runs, n) => {
        const mark = b.t === 'ul' ? '• ' : b.t === 'ol' ? `${n + 1}. ` : '';
        const kept = runs.filter((r) => r.img === undefined);
        return mark === '' ? kept : [{ s: mark }, ...kept];
      }),
    ),
  };
}

/** The keys of the pictures `blocks` show. */
export function pictures(blocks: Block[]): Set<number> {
  return new Set(blocks.flatMap((b) => b.lines.flatMap((runs) => runs.flatMap((r) => (r.img === undefined ? [] : [r.img])))));
}

/** `blocks` as the server takes them: a picture names the place of its file in the list sent (one whose file is not there is left out). */
export function placed(blocks: Block[], place: Map<number, number>): Block[] {
  return blocks.map((b) => ({
    ...b,
    lines: b.lines.map((runs) =>
      runs.flatMap((r) => {
        if (r.img === undefined) return [r];
        const part = place.get(r.img);
        return part === undefined ? [] : [{ s: '', img: part }];
      }),
    ),
  }));
}

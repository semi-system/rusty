import { createSignal, For, onMount, Show, type Component } from 'solid-js';
import { t, type MessageKey } from './i18n';
import { fill, linkOf, toBlocks, type Block } from './rich';

const EMOJI = ['😀', '😂', '😊', '😍', '😉', '🙏', '👍', '👎', '👏', '🎉', '🔥', '✅', '❌', '❤️', '😢', '🤔'];

const BUTTONS: [command: string, label: MessageKey, face: string][] = [
  ['bold', 'format.bold', 'B'],
  ['italic', 'format.italic', 'I'],
  ['underline', 'format.underline', 'U'],
  ['insertUnorderedList', 'format.bullets', '•≡'],
  ['insertOrderedList', 'format.numbers', '1≡'],
  ['formatBlock', 'format.quote', '❝'],
  ['removeFormat', 'format.clear', 'Tx'],
];

/** The text with its formatting: a toolbar over a field that is edited in place. It starts with `start` and says what it holds as blocks. */
export const Editor: Component<{
  start: Block[];
  onChange: (blocks: Block[]) => void;
  /** Where a picture of the start is shown from. */
  source: (key: number) => string | undefined;
  /** Takes a picture file as one of the message; none when it cannot. */
  onPicture: (file: File) => Promise<{ key: number; src: string } | null>;
}> = (props) => {
  let box!: HTMLDivElement;
  const [emoji, setEmoji] = createSignal(false);
  onMount(() => {
    fill(box, props.start, props.source);
    // Tags, not style attributes: the page's policy refuses inline styles, and the blocks are read from tags.
    document.execCommand?.('styleWithCSS', false, 'false');
  });
  const changed = () => props.onChange(toBlocks(box));
  const run = (command: string, value?: string) => {
    box.focus();
    document.execCommand?.(command, false, value);
    changed();
  };
  const link = () => {
    const kept = window.getSelection()?.rangeCount ? window.getSelection()!.getRangeAt(0).cloneRange() : null;
    const href = linkOf(window.prompt(t('format.linkAsk')) ?? '');
    if (href === null) return;
    box.focus();
    if (kept) {
      window.getSelection()?.removeAllRanges();
      window.getSelection()?.addRange(kept);
    }
    if (kept === null || kept.collapsed) run('insertText', href);
    run('createLink', href);
  };
  /** Puts the picture where the cursor was, else at the end. */
  const insert = async (file: File, at: Range | null) => {
    const made = await props.onPicture(file);
    if (made === null) return;
    const img = document.createElement('img');
    img.setAttribute('data-key', String(made.key));
    img.setAttribute('src', made.src);
    img.setAttribute('alt', '');
    if (at !== null && box.contains(at.commonAncestorContainer)) {
      at.deleteContents();
      at.insertNode(img);
    } else {
      box.appendChild(img);
    }
    changed();
  };
  let picker!: HTMLInputElement;
  let cursor: Range | null = null;
  // A press on a button must not take the selection away from the text.
  const hold = (e: MouseEvent) => e.preventDefault();
  return (
    <>
      <div class="formats" role="toolbar" aria-label={t('format.title')}>
        <For each={BUTTONS}>
          {([command, label, face]) => (
            <button type="button" class="icon" aria-label={t(label)} title={t(label)} onMouseDown={hold} onClick={() => run(command, command === 'formatBlock' ? 'blockquote' : undefined)}>
              {face}
            </button>
          )}
        </For>
        <button type="button" class="icon" aria-label={t('format.link')} title={t('format.link')} onMouseDown={hold} onClick={link}>
          🔗
        </button>
        <button
          type="button"
          class="icon"
          aria-label={t('format.picture')}
          title={t('format.picture')}
          onMouseDown={hold}
          onClick={() => {
            cursor = window.getSelection()?.rangeCount ? window.getSelection()!.getRangeAt(0).cloneRange() : null;
            picker.click();
          }}
        >
          🖼
        </button>
        <input
          ref={(el) => (picker = el)}
          type="file"
          accept="image/png,image/jpeg,image/gif,image/webp"
          hidden
          data-picture
          onChange={(e) => {
            const input = e.currentTarget;
            const file = input.files?.[0];
            if (file) void insert(file, cursor).then(() => (input.value = ''));
          }}
        />
        <button type="button" class="icon" aria-label={t('format.emoji')} title={t('format.emoji')} aria-expanded={emoji()} onMouseDown={hold} onClick={() => setEmoji(!emoji())}>
          ☺
        </button>
      </div>
      <Show when={emoji()}>
        <div class="formats">
          <For each={EMOJI}>
            {(e) => (
              <button
                type="button"
                class="icon"
                onMouseDown={hold}
                onClick={() => {
                  setEmoji(false);
                  run('insertText', e);
                }}
              >
                {e}
              </button>
            )}
          </For>
        </div>
      </Show>
      <div ref={(el) => (box = el)} class="body rich" contentEditable={true} role="textbox" aria-multiline="true" aria-label={t('compose.text')} onInput={changed} />
    </>
  );
};

import { describe, expect, it } from 'vitest';
import { likelyRefused, type Draftfile } from './files';

const bytes = (n: number, v: number) => Array.from({ length: n }, (_, i) => String.fromCharCode((v >> (8 * i)) & 0xff)).join('');

/** A zip that lists one entry of this name (only the parts that are read). */
function zip(entry: string): string {
  const central = 'PK\x01\x02' + bytes(24, 0) + bytes(2, entry.length) + bytes(16, 0) + entry;
  return btoa(central + 'PK\x05\x06' + bytes(6, 0) + bytes(2, 1) + bytes(4, central.length) + bytes(4, 0) + bytes(2, 0));
}

const file = (name: string, data = ''): Draftfile => ({ key: 1, name, size: 1, ref: { name, content_type: '', data } });

describe('files that servers refuse', () => {
  it('knows them by their name and by what a zip lists', () => {
    expect(likelyRefused(file('Setup.EXE'))).toBe(true);
    expect(likelyRefused(file('player.zip', zip('bin/player.exe')))).toBe(true);
    expect(likelyRefused(file('photos.zip', zip('owl.jpg')))).toBe(false);
    expect(likelyRefused(file('broken.zip', btoa('not a zip')))).toBe(false);
    expect(likelyRefused(file('report.pdf'))).toBe(false);
  });
});

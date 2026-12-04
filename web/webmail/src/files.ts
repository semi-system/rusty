/** The files of a message being written. */
import type { Attachment, FileRef } from './api';

/** The limits of the server (the webmail refuses more). */
export const MAX_FILES = 20;
export const MAX_FILE_BYTES = 15 * 1024 * 1024;

export interface Draftfile {
  /** What tells two files of the form apart (never sent). */
  key: number;
  name: string;
  size: number;
  ref: FileRef;
  /** A picture shown in the text: it goes along only while the text shows it. */
  inline?: boolean;
}

/** File types that Gmail and many other servers refuse, also inside a zip (their published lists; not every server has the same). */
const RISKY = new Set('ade adp apk appx appxbundle bat cab chm cmd com cpl diagcab diagcfg diagpkg dll dmg ex ex_ exe hta img ins iso isp jar jnlp js jse lib lnk mde mjs msc msi msix msixbundle msp mst nsh pif ps1 scr sct shb sys vb vbe vbs vhd vxd wsc wsf wsh xll'.split(' '));

const risky = (name: string) => RISKY.has(name.slice(name.lastIndexOf('.') + 1).toLowerCase());

/** The names a zip lists in its central directory; nothing for what is not one (or is too large for the plain form). */
function zipNames(bytes: string): string[] {
  const le = (at: number, n: number) => {
    let v = 0;
    for (let i = n - 1; i >= 0; i--) v = v * 256 + (bytes.charCodeAt(at + i) & 0xff);
    return v;
  };
  const end = bytes.lastIndexOf('PK\x05\x06');
  if (end < 0 || end + 22 > bytes.length) return [];
  const names: string[] = [];
  let at = le(end + 16, 4);
  for (let left = le(end + 10, 2); left > 0 && at + 46 <= bytes.length && bytes.startsWith('PK\x01\x02', at); left--) {
    const length = le(at + 28, 2);
    names.push(bytes.slice(at + 46, at + 46 + length));
    at += 46 + length + le(at + 30, 2) + le(at + 32, 2);
  }
  return names;
}

/** Whether the file is one that mail servers are likely to refuse. */
// shortcut: a zip inside a zip, other archive types and files already on the server (only their name is known) are not looked into.
export function likelyRefused(f: Draftfile): boolean {
  if (risky(f.name)) return true;
  if (!('data' in f.ref) || !/\.zip$/i.test(f.name)) return false;
  try {
    return zipNames(atob(f.ref.data)).some(risky);
  } catch {
    return false;
  }
}

let next = 0;

/** The attachments of a message of the person, as files of a new one: named, not read. */
export function filesOf(message: number, attachments: Attachment[]): Draftfile[] {
  return attachments.map((a, part) => ({ key: ++next, name: a.name ?? a.content_type, size: a.size, ref: { message, part } }));
}

/** A file the person picked, with its bytes in base64. */
export function readFile(file: File): Promise<Draftfile> {
  return new Promise((done, fail) => {
    const reader = new FileReader();
    reader.onerror = () => fail(reader.error ?? new Error('unreadable'));
    reader.onload = () => {
      const url = String(reader.result);
      done({ key: ++next, name: file.name, size: file.size, ref: { name: file.name, content_type: file.type, data: url.slice(url.indexOf(',') + 1) } });
    };
    reader.readAsDataURL(file);
  });
}

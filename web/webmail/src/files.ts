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

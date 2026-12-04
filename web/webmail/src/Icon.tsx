import type { Component } from 'solid-js';

/** Line icons drawn here (the page loads nothing from elsewhere). Always beside a label, so hidden from screen readers. */
const PATHS = {
  inbox: 'M3 13l3-8h12l3 8v6H3zM3 13h5l1.5 3h5L16 13h5',
  sent: 'M3 11l18-8-8 18-2-8zM11 13l10-10',
  drafts: 'M4 20h4L20 8l-4-4L4 16zM14 6l4 4',
  trash: 'M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 11v6M14 11v6',
  spam: 'M12 3a9 9 0 100 18 9 9 0 000-18zM6 6l12 12',
  archive: 'M3 4h18v4H3zM5 8v12h14V8M10 12h4',
  folder: 'M3 6h6l2 2h10v11H3z',
  outbox: 'M3 14v5h18v-5M12 15V4M7 9l5-5 5 5',
  calendar: 'M4 5h16v15H4zM4 10h16M8 3v4M16 3v4',
  settings: 'M4 7h10M18 7h2M4 17h4M12 17h8M16 5v4M10 15v4',
  plus: 'M12 5v14M5 12h14',
  compose: 'M12 5H5v14h14v-7M17 3l4 4-9 9H8v-4z',
  reply: 'M10 7L4 12l6 5v-3c5 0 8 1 10 5 0-6-3-9-10-9z',
  replyAll: 'M8 7l-6 5 6 5M13 7l-6 5 6 5v-3c4 0 7 1 9 5 0-6-3-9-9-9z',
  forward: 'M14 7l6 5-6 5v-3c-5 0-8 1-10 5 0-6 3-9 10-9z',
  sun: 'M12 8a4 4 0 100 8 4 4 0 000-8zM12 2v3M12 19v3M2 12h3M19 12h3M5 5l2 2M17 17l2 2M19 5l-2 2M7 17l-2 2',
  moon: 'M20 14A8 8 0 1110 4a6.5 6.5 0 0010 10z',
  mail: 'M3 6h18v12H3zM3 7l9 7 9-7',
  flag: 'M5 21V4h12l-2 4 2 4H5',
  print: 'M7 8V3h10v5M7 17H4V8h16v9h-3M7 14h10v7H7z',
  download: 'M12 4v11M7 10l5 5 5-5M5 20h14',
  search: 'M11 4a7 7 0 100 14 7 7 0 000-14zM16 16l5 5',
  clip: 'M20 11l-8 8a5 5 0 01-7-7l9-9a3.500 3.500 0 015 5l-9 9a2 2 0 01-3-3l8-8',
} as const;

export type IconName = keyof typeof PATHS;

export const Icon: Component<{ name: IconName }> = (props) => (
  <svg class="icon-svg" viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">
    <path d={PATHS[props.name]} />
  </svg>
);

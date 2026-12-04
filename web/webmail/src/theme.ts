import { createSignal } from 'solid-js';

/** Light unless the person chose dark; the choice is kept in this browser. */
const KEY = 'theme';

function stored(): boolean {
  try {
    return localStorage.getItem(KEY) === 'dark';
  } catch {
    return false;
  }
}

const [dark, setDark] = createSignal(stored());
export { dark };

export function showTheme(on: boolean = dark()): void {
  setDark(on);
  document.documentElement.dataset['theme'] = on ? 'dark' : 'light';
}

export function toggleTheme(): void {
  showTheme(!dark());
  try {
    localStorage.setItem(KEY, dark() ? 'dark' : 'light');
  } catch {
    // A browser that keeps nothing: the choice lasts until the page is closed.
  }
}

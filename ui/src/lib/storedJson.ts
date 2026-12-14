/** JSON value stored under `key` in localStorage, or null if absent or unreadable. */
export function loadStoredJson<T>(key: string): T | null {
  try {
    const raw = localStorage.getItem(key);
    if (!raw) return null;
    return JSON.parse(raw) as T;
  } catch {
    return null;
  }
}

/** Stores `value` as JSON under `key`; storage errors are ignored. */
export function saveStoredJson(key: string, value: unknown) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {}
}

/** Removes `key` from localStorage; storage errors are ignored. */
export function removeStored(key: string) {
  try {
    localStorage.removeItem(key);
  } catch {}
}

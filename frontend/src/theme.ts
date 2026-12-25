import { useCallback, useEffect, useState } from 'react';

export type ThemeMode = 'system' | 'light' | 'dark';

/** localStorage key holding the user's persisted theme selection. */
export const THEME_STORAGE_KEY = 'p4hub-theme';

/** Fallback mode when nothing (or something invalid) is persisted. */
export const DEFAULT_THEME_MODE: ThemeMode = 'system';

const DARK_MEDIA_QUERY = '(prefers-color-scheme: dark)';

function isThemeMode(value: unknown): value is ThemeMode {
  return value === 'system' || value === 'light' || value === 'dark';
}

function globalStorage(): Storage | undefined {
  try {
    return (globalThis as { localStorage?: Storage }).localStorage ?? undefined;
  } catch {
    // Storage can throw in privacy-restricted contexts; treat as unavailable.
    return undefined;
  }
}

/**
 * Reads the persisted theme selection.
 *
 * Defaults to `'system'` when nothing is stored or the stored value is not a
 * recognized mode (e.g. hand-edited localStorage).
 */
export function getStoredTheme(): ThemeMode {
  const stored = globalStorage()?.getItem(THEME_STORAGE_KEY);
  return isThemeMode(stored) ? stored : DEFAULT_THEME_MODE;
}

/** Persists the theme selection; silently no-ops when storage is unavailable. */
export function storeTheme(mode: ThemeMode): void {
  globalStorage()?.setItem(THEME_STORAGE_KEY, mode);
}

/** True when the OS currently prefers a dark color scheme. */
export function systemPrefersDark(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
    return false;
  }
  return window.matchMedia(DARK_MEDIA_QUERY).matches;
}

/**
 * Resolves an explicit mode to a concrete dark/light decision.
 *
 * `'system'` defers to the current OS preference (`systemDark`, which
 * defaults to a fresh `matchMedia` lookup); `'light'` / `'dark'` are absolute.
 */
export function resolveIsDark(mode: ThemeMode, systemDark: boolean = systemPrefersDark()): boolean {
  return mode === 'system' ? systemDark : mode === 'dark';
}

/** Syncs the `dark` class on `<html>` with the resolved dark state. */
export function applyDarkClass(isDark: boolean): void {
  if (typeof document === 'undefined') return;
  document.documentElement.classList.toggle('dark', isDark);
}

/**
 * React hook driving the theme: initializes from localStorage (defaulting to
 * `'system'`), keeps the `dark` class on `<html>` in sync, follows live OS
 * theme changes while in `'system'` mode, and persists every selection.
 */
export function useTheme(): {
  mode: ThemeMode;
  isDark: boolean;
  setMode: (mode: ThemeMode) => void;
} {
  const [mode, setModeState] = useState<ThemeMode>(getStoredTheme);
  const [systemDark, setSystemDark] = useState<boolean>(systemPrefersDark);

  // Track live OS-level changes to prefers-color-scheme.
  useEffect(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return;
    const mql = window.matchMedia(DARK_MEDIA_QUERY);
    // Re-sync in case the OS theme changed between first render and mount.
    setSystemDark(mql.matches);
    const handleChange = (event: MediaQueryListEvent): void => setSystemDark(event.matches);
    mql.addEventListener('change', handleChange);
    return () => mql.removeEventListener('change', handleChange);
  }, []);

  const isDark = resolveIsDark(mode, systemDark);

  // Apply the resolved state to <html>. The inline script in index.html has
  // already handled the pre-paint case; this keeps subsequent changes in sync.
  useEffect(() => {
    applyDarkClass(isDark);
  }, [isDark]);

  const setMode = useCallback((next: ThemeMode): void => {
    setModeState(next);
    storeTheme(next);
  }, []);

  return { mode, isDark, setMode };
}
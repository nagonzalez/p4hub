import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import {
  DEFAULT_THEME_MODE,
  THEME_STORAGE_KEY,
  applyDarkClass,
  getStoredTheme,
  resolveIsDark,
  storeTheme,
  systemPrefersDark,
} from './theme';

type MockGlobals = {
  localStorage?: Storage;
  window?: Window;
  document?: Document;
};

const globals = globalThis as unknown as MockGlobals;

function createStorageStub(initial: Record<string, string> = {}): Storage {
  const map = new Map<string, string>(Object.entries(initial));
  return {
    getItem: (key: string): string | null => map.get(key) ?? null,
    setItem: (key: string, value: string): void => {
      map.set(key, String(value));
    },
    removeItem: (key: string): void => {
      map.delete(key);
    },
    clear: (): void => {
      map.clear();
    },
    key: (index: number): string | null => [...map.keys()][index] ?? null,
    get length(): number {
      return map.size;
    },
  };
}

function stubMatchMedia(matches: boolean): void {
  const mql = {
    matches,
    media: '(prefers-color-scheme: dark)',
    onchange: null,
    addEventListener: (): void => {},
    removeEventListener: (): void => {},
    dispatchEvent: (): boolean => false,
  };
  globals.window = { matchMedia: () => mql } as unknown as Window;
}

function stubDocument(): Set<string> {
  const classes = new Set<string>();
  const classList = {
    contains: (token: string): boolean => classes.has(token),
    toggle: (token: string, force?: boolean): boolean => {
      const next = force ?? !classes.has(token);
      if (next) classes.add(token);
      else classes.delete(token);
      return next;
    },
  };
  globals.document = { documentElement: { classList } } as unknown as Document;
  return classes;
}

beforeEach(() => {
  delete globals.localStorage;
  delete globals.window;
  delete globals.document;
});

afterEach(() => {
  delete globals.localStorage;
  delete globals.window;
  delete globals.document;
});

describe('theme mode persistence', () => {
  it('defaults to system when no theme is stored', () => {
    expect(DEFAULT_THEME_MODE).toBe('system');
    globals.localStorage = createStorageStub();
    expect(getStoredTheme()).toBe('system');
  });

  it('falls back to system for unrecognized stored values', () => {
    globals.localStorage = createStorageStub({ [THEME_STORAGE_KEY]: 'banana' });
    expect(getStoredTheme()).toBe('system');
  });

  it('persists light and dark selections under the p4hub-theme key', () => {
    const storage = createStorageStub();
    globals.localStorage = storage;

    storeTheme('light');
    expect(storage.getItem(THEME_STORAGE_KEY)).toBe('light');
    expect(getStoredTheme()).toBe('light');

    storeTheme('dark');
    expect(storage.getItem(THEME_STORAGE_KEY)).toBe('dark');
    expect(getStoredTheme()).toBe('dark');

    storeTheme('system');
    expect(storage.getItem(THEME_STORAGE_KEY)).toBe('system');
    expect(getStoredTheme()).toBe('system');
  });

  it('degrades gracefully when localStorage is unavailable', () => {
    expect(getStoredTheme()).toBe('system');
    expect(() => storeTheme('dark')).not.toThrow();
  });
});

describe('matchMedia resolution', () => {
  it('follows the OS dark preference while in system mode', () => {
    stubMatchMedia(true);
    expect(systemPrefersDark()).toBe(true);
    expect(resolveIsDark('system')).toBe(true);

    stubMatchMedia(false);
    expect(systemPrefersDark()).toBe(false);
    expect(resolveIsDark('system')).toBe(false);
  });

  it('honors an explicit systemDark override', () => {
    expect(resolveIsDark('system', true)).toBe(true);
    expect(resolveIsDark('system', false)).toBe(false);
  });

  it('ignores the OS preference for explicit light and dark modes', () => {
    stubMatchMedia(true);
    expect(resolveIsDark('light')).toBe(false);
    expect(resolveIsDark('dark')).toBe(true);

    stubMatchMedia(false);
    expect(resolveIsDark('light')).toBe(false);
    expect(resolveIsDark('dark')).toBe(true);
  });

  it('resolves to light when matchMedia is unavailable', () => {
    expect(systemPrefersDark()).toBe(false);
    expect(resolveIsDark('system')).toBe(false);
  });
});

describe('applyDarkClass', () => {
  it('toggles the dark class on the html element', () => {
    const classes = stubDocument();
    applyDarkClass(true);
    expect(classes.has('dark')).toBe(true);
    applyDarkClass(false);
    expect(classes.has('dark')).toBe(false);
  });
});
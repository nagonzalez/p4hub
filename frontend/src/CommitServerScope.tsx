import {
  createContext,
  useContext,
  useState,
  type Dispatch,
  type ReactNode,
  type SetStateAction,
} from 'react';

/**
 * Global commit-server scope shared by every view.
 *
 * The app shell (App.tsx) owns the scope: it discovers the available commit
 * servers from `/api/v1/topology`, syncs the selection with the
 * `?commitServer=` URL parameter, and renders the top-bar selector. Each
 * view reads the same selection through `useCommitServerScope`, so its
 * per-page commit-server filter pills stay perfectly in sync with the
 * global scope.
 */
export interface CommitServerScope {
  /** Commit server IDs discovered from the topology (selector options). */
  servers: string[];
  /** Selected commit server IDs; an empty list means `All Commit Servers`. */
  selected: string[];
  /** Replaces the selection (shared across every view and the top bar). */
  setSelected: Dispatch<SetStateAction<string[]>>;
}

const CommitServerScopeContext = createContext<CommitServerScope | null>(null);

/** Provides the app-level commit-server scope to every descendant view. */
export function CommitServerScopeProvider({
  value,
  children,
}: {
  value: CommitServerScope;
  children: ReactNode;
}) {
  return (
    <CommitServerScopeContext.Provider value={value}>{children}</CommitServerScopeContext.Provider>
  );
}

/**
 * Reads the global commit-server scope.
 *
 * Views rendered outside a `CommitServerScopeProvider` (isolated unit tests,
 * storybook-style mounts) fall back to a local `All` selection so they keep
 * working standalone instead of crashing on a missing provider.
 */
export function useCommitServerScope(): CommitServerScope {
  const shared = useContext(CommitServerScopeContext);
  // Always called (rules of hooks); only used when no provider is present.
  const [localSelected, setLocalSelected] = useState<string[]>([]);
  return shared ?? { servers: [], selected: localSelected, setSelected: setLocalSelected };
}
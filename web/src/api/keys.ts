/** One factory, hierarchical: `['workspaces']` is the list, and everything the
 *  daemon says about one workspace sits under `['workspaces', name, …]`, so a
 *  write invalidates by prefix rather than by remembering every key it touched.
 *  Every part is JSON-serialisable, which is what makes the keys stable. */
export type Window = { lines: number; before: number }

export const keys = {
  machines: () => ['machines'] as const,
  workspaces: () => ['workspaces'] as const,
  status: (name: string) => ['workspaces', name, 'status'] as const,
  /** No `since` is the whole session, and the prefix of every window. */
  spend: (name: string, since?: string) =>
    since === undefined
      ? (['workspaces', name, 'spend'] as const)
      : (['workspaces', name, 'spend', since] as const),
  transcript: (name: string, window: Window) =>
    ['workspaces', name, 'transcript', window] as const,
  /** The `201` of a create, drawn until the sweep lists the name. */
  created: (name: string) => ['workspaces', name, 'created'] as const,
  repair: (name: string) => ['workspaces', name, 'repair'] as const,
  /** `null` is the workspace's repository, before a thread opens. */
  mentions: (name: string, thread: string | null, harness: string) =>
    ['workspaces', name, 'mentions', thread, harness] as const,
  threadSearch: (q: string) => ['thread-search', q] as const,
  threadStates: (name: string) => ['workspaces', name, 'thread-states'] as const,
  /** Who holds a guest link or a visit to one thread (ADR-0048). */
  guests: (name: string, thread: string) => ['workspaces', name, 'guests', thread] as const,
  commands: (name: string, thread: string | null, harness: string) =>
    ['workspaces', name, 'commands', thread, harness] as const,
  /** Rooted apart from `machines`: the sweep's prefix invalidation must not reread the store. */
  machineThreads: (machine: string) => ['machine-threads', machine] as const,
  sessions: () => ['sessions'] as const,
  /** The passkeys and signed-in devices (ADR-0044); apart from `sessions`, which are tmux's. */
  devices: () => ['devices'] as const,
  /** The hub accounts the owner lent Chat threads to (ADR-0049). */
  delegations: () => ['delegations'] as const,
  /** One join code per machine the page offers the command to. */
  joinCode: (machine: string) => ['join-code', machine] as const,
  /** The whole sweep, or one machine's report under it. */
  readiness: (machine?: string) =>
    machine === undefined
      ? (['readiness'] as const)
      : (['readiness', machine] as const),
  attention: () => ['attention'] as const,
  github: () => ['github'] as const,
  /** Under `github`, so a sign-in or sign-out that drops one drops both. */
  githubReadiness: () => ['github', 'readiness'] as const,
  repos: () => ['repos'] as const,
  hiddenOrgs: () => ['repos', 'hidden'] as const,
  notifications: () => ['notifications'] as const,
  /** The appliance's PR watch, one list for every thread's Checks. */
  pulls: () => ['pulls'] as const,
  about: () => ['about'] as const,
  /** What this browser's own push manager says (ADR-0047); no daemon read. */
  push: () => ['push'] as const,
  dictation: () => ['dictation'] as const,
  here: () => ['here'] as const,
  sshIdentity: () => ['ssh-identity'] as const,
  /** One workspace and everything under it, for a delete to drop. */
  workspace: (name: string) => ['workspaces', name] as const,
  /** Rooted apart from `machines`: a prefix invalidation of that class must
   *  not discard a directory listing held for the page's whole life.
   *  `null` is the machine's own `$HOME`, which only the far side can name. */
  dirs: (machine: string, path: string | null) =>
    ['dirs', machine, path] as const,
  probe: (machine: string, path: string) =>
    ['probe', machine, path] as const,
  /** The list, and one room under it, so a post or a resume invalidates both. */
  rooms: () => ['rooms'] as const,
  room: (name: string) => ['rooms', name] as const,
}

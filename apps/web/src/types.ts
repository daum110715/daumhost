export type ThemeName = 'plum' | 'cream' | 'teal';

export interface SshConfig {
  target: string;
  port: string;
  via: string;
}

export interface RelayConfig {
  enabled: boolean;
  url: string;
  token: string;
  pair_token: string;
}

export interface RelayPeer {
  device_id: string;
  name: string;
  platform: string;
  role: string;
  pubkey: string;
  fingerprint: string;
  online: boolean;
  connected_at: number;
}

export interface RelayRuntime {
  status: {
    kind: string;
    state: string;
    endpoint?: string | null;
    message?: string | null;
  };
  peers: RelayPeer[];
}

export interface UpdateCandidate {
  version: string;
  tag: string;
  prerelease: boolean;
  channel: 'stable' | 'preview';
  published_at?: string | null;
  html_url?: string | null;
  notes: string;
}

export interface UpdateProgress {
  phase: 'manifest' | 'download' | 'apply' | 'verify' | 'rollback';
  bytes_done: number;
  bytes_total: number;
  files_done: number;
  files_total: number;
  file?: string | null;
  attempt?: number | null;
}

export interface UpdateRuntimeState {
  state: string;
  at: number | null;
  message: string;
  available?: UpdateCandidate | null;
  rollback_version?: string | null;
  pending_version?: string | null;
  progress?: UpdateProgress | null;
}

export interface WorkspaceEntry {
  name: string;
  path: string;
  env: Record<string, string>;
}

export interface ShellRule {
  command: string;
  cwd: string;
}

export interface ShellConfig {
  enabled: boolean;
  yolo: boolean;
  rules: ShellRule[];
}

export interface AppConfig {
  device_id?: string | null;
  ssh: SshConfig;
  relay: RelayConfig;
  workspaces: WorkspaceEntry[];
  parallel: number;
  paused: boolean;
  manage: 'off' | 'ask' | 'allow';
  shell: ShellConfig;
  clipboard: boolean;
  theme: ThemeName;
  autostart: boolean;
  shortcut: boolean;
  autoUpdate?: boolean;
  updateChannel?: 'stable' | 'preview';
  rest: boolean;
}

export interface TunnelState {
  state: string;
  since?: number | null;
  message?: string | null;
  error?: string | null;
  port?: number | null;
  retryAt?: number | null;
  wait?: number | null;
  via?: boolean;
}

export interface ActiveJobView {
  id: number;
  kind: string;
  what: string;
  started: number;
  n: number;
  total?: number | null;
}

export interface QueuedJobView {
  id: number;
  kind: string;
  what: string;
  at: number;
}

export interface FinishedJobView {
  id: number;
  what: string;
  started: number;
  ms: number;
  ok: boolean;
  files: string[];
  paths: string[];
  tail: string;
}

export interface PendingShellApproval {
  id: string;
  command: string;
  cwd: string;
  workspace?: string | null;
  timeout: number;
  at: number;
}

export interface PendingManageApproval {
  id: string;
  action: string;
  name?: string | null;
  path?: string | null;
  lines?: string[];
  presets?: string[];
  at: number;
}

export interface EnvFieldSpec {
  key: string;
  label?: string | null;
  required?: boolean;
  placeholder?: string | null;
  hint?: string | null;
  type?: string | null;
  default?: string | null;
}

export interface WorkspaceView {
  name: string;
  error?: string | null;
  fields: EnvFieldSpec[];
  presets: Array<{ name: string; description: string }>;
  missing: string[];
}

export interface MachineHistory {
  t: number;
  cpu: number[];
  mem: number[];
  gpu?: number[] | null;
  cpuName: string;
  cores: number;
  memTotal: number;
  gpuName?: string | null;
}

export interface ShelfFile {
  url?: string | null;
  path: string;
  name: string;
}

export interface ShelfGroup {
  name: string;
  at: number;
  ms?: number | null;
  what: string;
  files: ShelfFile[];
}

export interface DeviceDescriptor {
  id: string;
  name: string;
  platform: string;
  role: string;
  protocol: number;
  features: string[];
  transport_kind: string;
  online: boolean;
  last_seen_ms: number;
}

export interface SessionInfo {
  id: string;
  kind: string;
  peer_device?: string | null;
  transport: string;
  started_ms: number;
}

export interface FeedLine {
  n: number;
  t: number;
  kind: string;
  text: string;
  job?: number;
  live?: boolean;
}

export interface DaemonUiState {
  tunnel: TunnelState;
  running: ActiveJobView[];
  queued: QueuedJobView[];
  parallel: number;
  manage: {
    mode: 'off' | 'ask' | 'allow';
    pending: PendingManageApproval | null;
    behind: number;
  };
  jobs: FinishedJobView[];
  today: { done: number; failed: number };
  workerError: string | null;
  config: AppConfig;
  workspaces: WorkspaceView[];
  shell: {
    mode: string;
    admin: boolean;
    workspaces: string[];
    pending: PendingShellApproval | null;
    behind: number;
    rules: ShellRule[];
  };
  elevate: { on: boolean; admin: boolean };
  missing: string[];
  autostart: boolean;
  shortcut: boolean;
  canShortcut: boolean;
  platform: string;
  deviceId: string;
  devicePubKey?: string;
  deviceFingerprint?: string;
  relay?: RelayRuntime;
  devices: DeviceDescriptor[];
  sessions: SessionInfo[];
  machine: MachineHistory;
  shelf: ShelfGroup[];
  update: UpdateRuntimeState;
  updateChannel?: 'stable' | 'preview';
  version: { name: string; kind: string; at?: number | null };
  desktopVersion?: string | null;
  autoUpdate: boolean;
  clipboard: { on: boolean; last: unknown; going: unknown; waiting: unknown };
  theme: ThemeName;
  paths: { log: string };
  page?: string;
  boot: string;
}

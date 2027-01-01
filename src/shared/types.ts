export type QuotaUnit = 'percent' | 'usd' | 'tokens' | 'credits' | 'info';
export type QuotaDisplayMode = 'remaining' | 'used';
export type QuotaStatus = 'ok' | 'warning' | 'critical' | 'disabled' | 'info';
export type QuotaAvailability = 'live' | 'cached' | 'unavailable' | 'informational';
export type AgentState = 'idle' | 'thinking' | 'toolUse' | 'error' | 'unknown';

export interface QuotaBucket {
  id: string;
  label: string;
  remainingPct: number | null;
  usedPct: number | null;
  unit: QuotaUnit;
  usedValue: number | null;
  limitValue: number | null;
  remainingValue: number | null;
  windowMinutes: number | null;
  resetAtMs: number | null;
  resetText: string | null;
  status: QuotaStatus;
  group: string | null;
}

export interface QuotaSnapshot {
  providerId: string;
  providerLabel: string;
  planLabel: string;
  fetchedAtMs: number;
  stale: boolean;
  availability: QuotaAvailability;
  buckets: QuotaBucket[];
  creditsLabel: string | null;
  activeModel: string | null;
  agentState: AgentState;
  contextUsedPct: number | null;
  conversationId?: string | null;
  errorMessage: string | null;
}

export interface ProviderInfo {
  id: string;
  label: string;
  available: boolean;
  detail: string;
}

export interface DailyRow {
  date: string;
  total: number;
  input: number;
  cached: number;
  cacheWrite: number;
  output: number;
  requests: number;
  sessions: number;
  billedCents: number;
}

export interface DailySummary {
  days: number;
  total: number;
  input: number;
  cached: number;
  cacheWrite: number;
  output: number;
  requests: number;
  activeDays: number;
  cacheHitPct: number;
  billedCents: number;
}

export interface DailyTokensReport {
  ok: boolean;
  days: number;
  sourceFilter: string;
  timezone: string;
  today: DailyRow;
  summary7d: DailySummary;
  summary14d: DailySummary;
  summary30d: DailySummary;
  series: DailyRow[];
  availableSources: string[];
}

export interface ActiveSessionInfo {
  id: string;
  source: string;
  title: string;
  project: string;
  model: string;
  rounds: number;
  isThinking: boolean;
  totalTokens: number;
  inputTokens: number;
  cachedTokens: number;
  outputTokens: number;
  ctxUsed: number;
  ctxMax: number;
  ctxPct: number;
  cacheHitPct: number;
  lastActiveMs: number;
}

export interface SourceHealth {
  id: string;
  label: string;
  status: 'ready' | 'missing' | 'disabled' | 'error';
  recordCount: number;
  message: string | null;
}

export interface TelemetrySnapshot {
  ok: boolean;
  tsMs: number;
  idleMinutes: number;
  hasSessions: boolean;
  session: ActiveSessionInfo | null;
  quota: QuotaSnapshot;
  today: DailyRow;
  recentSessions: ActiveSessionInfo[];
  availableProviders: ProviderInfo[];
  sourceHealth: SourceHealth[];
  availableSources: string[];
  demoMode: boolean;
}

export interface DataPathsConfig {
  usageDockHome: string;
  antigravityHome: string;
  agyCliStateFile: string;
  cursorMonitorHome: string;
  legacyJsonPath: string;
  customQuotaCommand: string;
  customQuotaJsonPath: string;
  customUsageJsonPath: string;
}

export interface UsageSourcesToggle {
  usageDockSqlite: boolean;
  agyLocalLive: boolean;
  cursorMonitorJson: boolean;
  legacyUsageJson: boolean;
  customUsageJson: boolean;
}

export interface PetPrefs {
  prefsVersion: number;
  language: 'auto' | 'en' | 'zh-CN';
  size: number;
  opacity: number;
  bubbleAutoHideSec: number;
  soundSet: 'dragon' | 'boing' | 'nya' | 'duck' | 'off';
  volume: number;
  turnCostBubble: boolean;
  completionEasterEgg: boolean;
  windowMode: 'global' | 'follow';
  followProcessNames: string[];
  dockCorner: 'bottom-right' | 'bottom-left' | 'top-right' | 'top-left';
  snapToCorners: boolean;
  pinnedX: number | null;
  pinnedY: number | null;
  pinnedMonitor: string | null;
  autoStart: boolean;
  hideFromDock: boolean;
  patCount: number;
  packId: string;
  customDialogues: string[];
  customFrames: Record<string, string>;
  quotaProviderMode: string;
  quotaDisplayMode: QuotaDisplayMode;
  quotaPriority: string[];
  sourceFilter: string;
  timezone: 'local' | 'UTC' | 'SGT';
  monthlyTokenBudgetMillions: number;
  monthlyUsdBudget: number;
  cursorFallbackUsdLimit: number;
  paths: DataPathsConfig;
  enabledUsageSources: UsageSourcesToggle;
}

export interface SoundPackFiles {
  press: string;
  release: string;
  combo: string;
  alert: string;
}

export interface CharacterPack {
  schemaVersion: number;
  id: string;
  name: string;
  shortNames?: Record<string, string>;
  author: string;
  license: string;
  attribution: string;
  icon: string;
  defaultSize: number;
  expressions: string[];
  states: {
    idle: number;
    sleep: number;
    thinking: number[];
    celebrate: number;
    warn: number;
    critical: number;
    drag?: number | null;
    pokePool: number[];
  };
  cursors: { grab: string; grabbing: string };
  sounds: Record<string, SoundPackFiles>;
  dialogues: Record<string, string[]>;
}

export interface CharacterPackSummary {
  id: string;
  name: string;
  author: string;
  license: string;
  rootDir: string;
}

export interface TurnEndEvent {
  deltaTokens: number;
  deltaPrimaryPct: number;
  sessionTotalTokens: number;
  ctxPct: number;
}

export interface PetVisualState {
  mood: 'idle' | 'sleep' | 'thinking' | 'celebrate' | 'warn' | 'critical' | 'poke' | 'combo';
  expressionIndex: number;
  customSlot: string;
  alertBadge: string | null;
  alertLevel: 'warning' | 'critical' | null;
  alertRemainingPct?: number | null;
  alertIsUsd?: boolean | null;
  turnEndEvent: TurnEndEvent | null;
}

export interface BubbleCommandPayload {
  kind: 'quota' | 'dialogue' | 'turn-end';
  dialogue?: string | null;
  turnEndEvent?: TurnEndEvent | null;
  resetTimer?: boolean | null;
  generation?: number | null;
}

export interface BootstrapPayload {
  prefs: PetPrefs;
  pack: CharacterPack;
  packRootDir: string | null;
  availablePacks: CharacterPackSummary[];
  snapshot: TelemetrySnapshot;
  visualState: PetVisualState;
  demoMode: boolean;
  supportsHideFromDock?: boolean;
}

export interface PackChangedPayload {
  pack: CharacterPack;
  packRootDir: string | null;
}

export interface SnapResponse {
  snapped: boolean;
  stillDragging: boolean;
  prefs: PetPrefs;
}

export interface TelemetryUpdatePayload {
  snapshot: TelemetrySnapshot;
  visualState: PetVisualState;
}

export interface PokeResponse {
  outcome: { expressionIndex: number; triggeredCombo: boolean };
  visualState: PetVisualState;
  patCount: number;
  dialogue: string;
}

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import {
  applyLocaleClass,
  formatBucketParts,
  formatContextDisplay,
  formatTokens,
  formatTurnEndDelta,
  getBucketBarPercent,
  pickTurnEndPrimaryBucket,
  selectBubbleBuckets,
  type ToneKind,
} from './shared/format';
import { createIcon } from './shared/icons';
import { resolveLocale, t } from './shared/i18n';
import type {
  BootstrapPayload,
  BubbleCommandPayload,
  CharacterPack,
  PackChangedPayload,
  PetPrefs,
  QuotaBucket,
  TelemetrySnapshot,
  TelemetryUpdatePayload,
  TurnEndEvent,
} from './shared/types';

type ActiveKind = 'none' | 'quota' | 'dialogue' | 'turn-end';

const bubbleEl = document.getElementById('bubble') as HTMLDivElement;

let prefs: PetPrefs | null = null;
let pack: CharacterPack | null = null;
let snapshot: TelemetrySnapshot | null = null;

let activeKind: ActiveKind = 'none';
let activeGeneration: number | null = null;
let bubbleRenderSeq = 0;
let lastSyncedHeight = 0;
let hideTimer: number | null = null;
let watchdogTimer: number | null = null;
let hideDeadlineMs = 0;
let remainingHideMs = 0;
let hoveringBubble = false;

function clearHideTimer() {
  if (hideTimer !== null) {
    window.clearTimeout(hideTimer);
    hideTimer = null;
  }
}

function stopWatchdog() {
  if (watchdogTimer !== null) {
    window.clearInterval(watchdogTimer);
    watchdogTimer = null;
  }
}

function isPointerInsideBubble(): boolean {
  try {
    return bubbleEl.matches(':hover');
  } catch {
    return false;
  }
}

function pauseForHover() {
  hoveringBubble = true;
  if (hideDeadlineMs > 0) {
    remainingHideMs = Math.max(500, hideDeadlineMs - Date.now());
    hideDeadlineMs = 0;
  }
  clearHideTimer();
}

function dismissOnTimeout() {
  if (activeKind === 'none') return;
  if (isPointerInsideBubble()) {
    hoveringBubble = true;
    remainingHideMs = Math.max(remainingHideMs, 1000);
    hideDeadlineMs = 0;
    clearHideTimer();
    return;
  }
  void dismissBubble();
}

function armCountdown(ms: number) {
  clearHideTimer();
  remainingHideMs = Math.max(400, ms);
  if (hoveringBubble || isPointerInsideBubble()) {
    hoveringBubble = true;
    hideDeadlineMs = 0;
    return;
  }
  hoveringBubble = false;
  hideDeadlineMs = Date.now() + remainingHideMs;
  hideTimer = window.setTimeout(() => {
    dismissOnTimeout();
  }, remainingHideMs);
}

function ensureWatchdog() {
  if (watchdogTimer !== null) return;
  watchdogTimer = window.setInterval(() => {
    if (activeKind === 'none') {
      stopWatchdog();
      return;
    }
    const hovered = isPointerInsideBubble();
    if (!hoveringBubble && hovered) {
      pauseForHover();
      return;
    }
    if (hoveringBubble && !hovered) {
      hoveringBubble = false;
      if (remainingHideMs > 0) {
        armCountdown(remainingHideMs);
      }
      return;
    }
    if (!hoveringBubble && hideDeadlineMs > 0 && Date.now() >= hideDeadlineMs) {
      dismissOnTimeout();
      return;
    }
    if (
      !hoveringBubble &&
      hideDeadlineMs === 0 &&
      hideTimer === null &&
      prefs &&
      activeKind === 'quota' &&
      prefs.bubbleAutoHideSec > 0
    ) {
      armCountdown(prefs.bubbleAutoHideSec * 1000);
    }
  }, 400);
}

function scheduleAutoHide(seconds: number) {
  clearHideTimer();
  if (seconds <= 0) {
    hideDeadlineMs = 0;
    remainingHideMs = 0;
    stopWatchdog();
    return;
  }
  hoveringBubble = isPointerInsideBubble();
  remainingHideMs = seconds * 1000;
  ensureWatchdog();
  if (hoveringBubble) {
    hideDeadlineMs = 0;
    return;
  }
  armCountdown(remainingHideMs);
}

function resetHiddenState() {
  bubbleRenderSeq += 1;
  clearHideTimer();
  stopWatchdog();
  activeKind = 'none';
  activeGeneration = null;
  lastSyncedHeight = 0;
  hoveringBubble = false;
  hideDeadlineMs = 0;
  remainingHideMs = 0;
  bubbleEl.classList.remove('turn-end');
}

async function dismissBubble() {
  resetHiddenState();
  bubbleEl.replaceChildren();
  try {
    await invoke('hide_bubble_window');
  } catch {
    // Window may be closing.
  }
}

function createDot(color: string): HTMLSpanElement {
  const dot = document.createElement('span');
  dot.className = 'dot dot-sm';
  dot.style.backgroundColor = color;
  return dot;
}

function createBucketItem(
  label: string,
  pctText: string,
  pct: number,
  tone: ToneKind,
  dotColor: string,
  detailLeft: string,
  detailRight: string,
  extraClass = '',
): HTMLDivElement {
  const item = document.createElement('div');
  item.className = extraClass ? `bucket-item ${extraClass}` : 'bucket-item';

  const top = document.createElement('div');
  top.className = 'bucket-top';

  const left = document.createElement('span');
  left.className = 'bucket-left';
  const nameEl = document.createElement('span');
  nameEl.className = 'bucket-name';
  nameEl.textContent = label;
  left.append(createDot(dotColor), nameEl);

  const pctEl = document.createElement('span');
  pctEl.className = tone === 'ok' ? 'bucket-pct num' : `bucket-pct num ${tone}`;
  pctEl.textContent = pctText;

  top.append(left, pctEl);

  const track = document.createElement('div');
  track.className =
    tone === 'crit' ? 'meter-track crit' : tone === 'warn' ? 'meter-track warn' : 'meter-track';

  const fill = document.createElement('div');
  fill.className = tone === 'ok' ? 'meter-fill' : `meter-fill ${tone}`;
  fill.style.width = `${Math.max(0, Math.min(100, pct))}%`;
  track.append(fill);

  item.append(top, track);

  if (detailLeft || detailRight) {
    const sub = document.createElement('div');
    sub.className = 'bucket-sub num';
    const leftSpan = document.createElement('span');
    leftSpan.textContent = detailLeft;
    const rightSpan = document.createElement('span');
    rightSpan.textContent = detailRight;
    sub.append(leftSpan, rightSpan);
    item.append(sub);
  }

  return item;
}

function createQuotaBucketRow(
  b: QuotaBucket,
  locale: 'en' | 'zh-CN',
  displayMode: PetPrefs['quotaDisplayMode'],
): HTMLDivElement {
  const parts = formatBucketParts(b, locale, displayMode);
  return createBucketItem(
    b.label,
    parts.pctText,
    getBucketBarPercent(b, displayMode),
    parts.tone,
    parts.dotColor,
    parts.detailLeft,
    parts.detailRight,
  );
}

async function presentMeasuredWindow(seq: number, forceShow: boolean, resizeOnly = false) {
  const measuredH = Math.ceil(bubbleEl.offsetHeight) + 16;
  if (!forceShow && Math.abs(measuredH - lastSyncedHeight) < 3) {
    return;
  }
  try {
    await invoke('show_bubble_window', {
      height: measuredH,
      generation: activeGeneration,
      resizeOnly,
    });
  } catch {
    return;
  }
  if (seq !== bubbleRenderSeq) {
    return;
  }
  lastSyncedHeight = measuredH;
}

async function renderQuotaBubble(resetTimer: boolean) {
  if (!prefs) return;
  const seq = ++bubbleRenderSeq;
  const wasHidden = activeKind === 'none';
  activeKind = 'quota';
  const locale = resolveLocale(prefs.language);
  applyLocaleClass(locale);
  const L = t(locale);
  bubbleEl.classList.remove('turn-end');

  // Arm auto-hide BEFORE awaiting IPC so concurrent telemetry refreshes never swallow it.
  if (resetTimer) {
    scheduleAutoHide(prefs.bubbleAutoHideSec);
  }

  const q = snapshot?.quota;
  const s = snapshot?.session;
  const chipLabel = q?.planLabel || q?.providerLabel || '';

  const frag = document.createDocumentFragment();

  const head = document.createElement('div');
  head.className = 'bubble-head';

  const headLeft = document.createElement('div');
  headLeft.className = 'bubble-head-left';
  const titleEl = document.createElement('span');
  titleEl.className = 'eyebrow';
  titleEl.textContent = q?.stale ? `${L.quotaBubbleTitle} · ${L.staleTag}` : L.quotaBubbleTitle;
  headLeft.append(createDot('var(--accent)'), titleEl);
  head.append(headLeft);

  if (chipLabel) {
    const chip = document.createElement('span');
    chip.className = q?.stale ? 'chip warn bubble-plan-chip' : 'chip bubble-plan-chip';
    chip.textContent = chipLabel;
    chip.title = chipLabel;
    head.append(chip);
  } else {
    const hintEl = document.createElement('span');
    hintEl.className = 'bubble-hint';
    hintEl.textContent = L.clickDialogueHint;
    head.append(hintEl);
  }
  frag.append(head);

  const list = document.createElement('div');
  list.className = 'bucket-list';

  const displayMode = prefs.quotaDisplayMode ?? 'remaining';
  if (q && q.buckets.length > 0) {
    const shown = selectBubbleBuckets(q.buckets, 4);
    for (const b of shown) {
      list.append(createQuotaBucketRow(b, locale, displayMode));
    }
  } else {
    const emptyEl = document.createElement('div');
    emptyEl.className = 'bubble-empty';
    emptyEl.textContent = q?.errorMessage ?? L.noQuotaData;
    list.append(emptyEl);
  }

  if (s && s.ctxMax > 0) {
    const ctxTone: ToneKind = s.ctxPct >= 80 ? 'crit' : s.ctxPct >= 55 ? 'warn' : 'info';
    const ctxParts = formatContextDisplay(s.ctxUsed, s.ctxMax, s.ctxPct, locale, displayMode);
    list.append(
      createBucketItem(
        L.contextLabel,
        ctxParts.pctText,
        ctxParts.barPct,
        ctxTone,
        'var(--info)',
        ctxParts.detailLeft,
        L.contextActive,
        'ctx-divider',
      ),
    );
  }
  frag.append(list);

  const sessTok = s ? formatTokens(s.totalTokens) : '--';
  const cacheTxt = s ? `${s.cacheHitPct.toFixed(0)}%` : '--';
  const todayTok = snapshot ? formatTokens(snapshot.today.total) : '--';

  const foot = document.createElement('div');
  foot.className = 'bubble-foot-grid';
  const stats: Array<[string, string]> = [
    [L.sessionLabel, sessTok],
    [L.cacheLabel, cacheTxt],
    [L.todayLabel, todayTok],
  ];
  for (const [k, v] of stats) {
    const cell = document.createElement('div');
    const kEl = document.createElement('div');
    kEl.className = 'mini-stat-k';
    kEl.textContent = k;
    const vEl = document.createElement('div');
    vEl.className = 'mini-stat-v num';
    vEl.textContent = v;
    cell.append(kEl, vEl);
    foot.append(cell);
  }
  frag.append(foot);

  if (prefs.sourceFilter !== 'all') {
    const note = document.createElement('div');
    note.className = 'bubble-filter-note';
    note.textContent = `${L.filterTag}: ${prefs.sourceFilter}`;
    frag.append(note);
  }

  bubbleEl.replaceChildren(frag);
  await presentMeasuredWindow(seq, wasHidden || resetTimer, !wasHidden && !resetTimer);
  if (seq !== bubbleRenderSeq) return;
}

async function renderDialogueBubble(line: string) {
  if (!prefs) return;
  const seq = ++bubbleRenderSeq;
  activeKind = 'dialogue';
  const locale = resolveLocale(prefs.language);
  applyLocaleClass(locale);
  const L = t(locale);
  bubbleEl.classList.remove('turn-end');
  scheduleAutoHide(prefs.bubbleAutoHideSec);

  const head = document.createElement('div');
  head.className = 'bubble-head';

  const headLeft = document.createElement('div');
  headLeft.className = 'bubble-head-left';
  const icoWrap = document.createElement('span');
  icoWrap.className = 'bubble-head-accent';
  icoWrap.append(createIcon('spark'));
  const titleEl = document.createElement('span');
  titleEl.className = 'eyebrow';
  const shortTitle =
    pack?.shortNames?.[locale] || pack?.shortNames?.en || pack?.name || 'Familiar';
  titleEl.textContent = shortTitle;
  titleEl.title = pack?.name ?? shortTitle;
  headLeft.append(icoWrap, titleEl);

  const hintEl = document.createElement('span');
  hintEl.className = 'bubble-hint';
  hintEl.textContent = L.clickHideHint;
  head.append(headLeft, hintEl);

  const body = document.createElement('div');
  body.className = 'dialogue-quote';
  body.textContent = line;

  bubbleEl.replaceChildren(head, body);
  await presentMeasuredWindow(seq, true);
  if (seq !== bubbleRenderSeq) return;
}

async function renderTurnEndBubble(ev: TurnEndEvent) {
  if (!prefs) return;
  const seq = ++bubbleRenderSeq;
  activeKind = 'turn-end';
  const locale = resolveLocale(prefs.language);
  applyLocaleClass(locale);
  const L = t(locale);
  bubbleEl.classList.add('turn-end');
  scheduleAutoHide(10);

  const head = document.createElement('div');
  head.className = 'bubble-head';

  const headLeft = document.createElement('div');
  headLeft.className = 'bubble-head-left';
  const okDot = createDot('var(--ok)');
  okDot.style.boxShadow = '0 0 6px var(--ok)';
  const titleEl = document.createElement('span');
  titleEl.className = 'eyebrow turn-done';
  titleEl.textContent = L.turnDoneTitle;
  headLeft.append(okDot, titleEl);

  const autoChip = document.createElement('span');
  autoChip.className = 'chip ok num';
  autoChip.textContent = L.turnAutoHide;
  head.append(headLeft, autoChip);

  const hero = document.createElement('div');
  hero.className = 'turn-hero';

  const heroLeft = document.createElement('div');
  const numEl = document.createElement('span');
  numEl.className = 'turn-hero-num num';
  const unitEl = document.createElement('span');
  unitEl.className = 'turn-hero-unit';
  if (ev.deltaTokens > 0) {
    numEl.textContent = `+${formatTokens(ev.deltaTokens)}`;
    unitEl.textContent = 'tokens';
  } else {
    numEl.textContent = formatTokens(ev.sessionTotalTokens);
    unitEl.textContent = L.sessionLabel;
  }
  heroLeft.append(numEl, unitEl);
  hero.append(heroLeft);

  const displayMode = prefs.quotaDisplayMode ?? 'remaining';

  if (ev.deltaPrimaryPct > 0) {
    const deltaChip = document.createElement('span');
    deltaChip.className = 'chip warn num';
    deltaChip.textContent = formatTurnEndDelta(ev.deltaPrimaryPct, displayMode);
    hero.append(deltaChip);
  }

  const sub = document.createElement('div');
  sub.className = 'turn-sub num';
  const primary = snapshot ? pickTurnEndPrimaryBucket(snapshot.quota.buckets) : undefined;
  if (primary) {
    const parts = formatBucketParts(primary, locale, displayMode);
    const leftSpan = document.createElement('span');
    leftSpan.textContent = `${primary.label} · ${parts.pctText}`;
    sub.append(leftSpan);
  }
  const ctxDisplay = formatContextDisplay(0, 1, ev.ctxPct, locale, displayMode);
  const ctxSpan = document.createElement('span');
  ctxSpan.textContent = `${L.contextLabel} ${ctxDisplay.pctText}`;
  sub.append(ctxSpan);

  bubbleEl.replaceChildren(head, hero, sub);
  await presentMeasuredWindow(seq, true);
  if (seq !== bubbleRenderSeq) return;
}

bubbleEl.addEventListener('mouseenter', () => {
  pauseForHover();
});

function resumeAfterLeave() {
  if (!hoveringBubble) return;
  hoveringBubble = false;
  if (activeKind !== 'none' && remainingHideMs > 0) {
    armCountdown(remainingHideMs);
  }
}

bubbleEl.addEventListener('mouseleave', resumeAfterLeave);
document.documentElement.addEventListener('mouseleave', resumeAfterLeave);
window.addEventListener('blur', resumeAfterLeave);
window.addEventListener('keydown', (e) => {
  if (e.key === 'Escape' && activeKind !== 'none') {
    void dismissBubble();
  }
});

async function init() {
  const boot = await invoke<BootstrapPayload>('get_bootstrap');
  prefs = boot.prefs;
  pack = boot.pack;
  snapshot = boot.snapshot;
  applyLocaleClass(resolveLocale(prefs.language));

  await listen<BubbleCommandPayload>('familiar://bubble-command', async (ev) => {
    const cmd = ev.payload;
    if (typeof cmd.generation === 'number') {
      activeGeneration = cmd.generation;
    }
    if (cmd.kind === 'quota') {
      await renderQuotaBubble(cmd.resetTimer ?? true);
    } else if (cmd.kind === 'dialogue' && cmd.dialogue) {
      await renderDialogueBubble(cmd.dialogue);
    } else if (cmd.kind === 'turn-end' && cmd.turnEndEvent) {
      await renderTurnEndBubble(cmd.turnEndEvent);
    }
  });

  await listen('familiar://bubble-hidden', () => {
    resetHiddenState();
  });

  await listen<TelemetryUpdatePayload>('familiar://telemetry', async (ev) => {
    snapshot = ev.payload.snapshot;
    if (activeKind === 'quota') {
      await renderQuotaBubble(false);
    }
  });

  await listen<PetPrefs>('familiar://prefs-changed', (ev) => {
    prefs = ev.payload;
    applyLocaleClass(resolveLocale(prefs.language));
    if (activeKind === 'quota') {
      void renderQuotaBubble(false);
    }
  });

  await listen<PackChangedPayload>('familiar://pack-changed', (ev) => {
    pack = ev.payload.pack;
  });
}

void init();

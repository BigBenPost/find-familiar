import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import {
  applyLocaleClass,
  formatAge,
  formatBucketParts,
  formatContextDisplay,
  formatTokens,
  getBucketBarPercent,
  resolveSourceColor,
  type ToneKind,
} from './shared/format';
import { createIcon } from './shared/icons';
import { resolveLocale, t } from './shared/i18n';
import type {
  BootstrapPayload,
  PetPrefs,
  QuotaBucket,
  TelemetrySnapshot,
  TelemetryUpdatePayload,
} from './shared/types';

const cardEl = document.getElementById('card') as HTMLDivElement;

let prefs: PetPrefs | null = null;
let snapshot: TelemetrySnapshot | null = null;
let initialized = false;
let lastErrorBanner = '';

let titleTextEl: HTMLSpanElement;
let badgesEl: HTMLDivElement;
let closeBtnEl: HTMLButtonElement;
let sessionDotEl: HTMLSpanElement;
let sessionTextEl: HTMLSpanElement;
let modelTagEl: HTMLSpanElement;
let providerLabelEl: HTMLLabelElement;
let selProviderEl: HTMLSelectElement;
let bucketsEl: HTMLDivElement;
let errorBannerEl: HTMLDivElement;
let kTodayEl: HTMLDivElement;
let vTodayEl: HTMLDivElement;
let kSessEl: HTMLDivElement;
let vSessEl: HTMLDivElement;
let kCacheEl: HTMLDivElement;
let vCacheEl: HTMLDivElement;
let chkFollowEl: HTMLInputElement;
let lblFollowEl: HTMLSpanElement;
let chkAutostartEl: HTMLInputElement;
let lblAutostartEl: HTMLSpanElement;
let patsEl: HTMLSpanElement;
let btnHeatmapTextEl: HTMLSpanElement;
let btnSettingsTextEl: HTMLSpanElement;
let btnRefreshTextEl: HTMLSpanElement;
let btnQuitTextEl: HTMLSpanElement;

function createSwitch(id: string): [HTMLSpanElement, HTMLInputElement] {
  const wrap = document.createElement('span');
  wrap.className = 'switch';
  const input = document.createElement('input');
  input.type = 'checkbox';
  input.id = id;
  const slider = document.createElement('span');
  slider.className = 'switch-slider';
  wrap.append(input, slider);
  return [wrap, input];
}

function ensureSkeleton() {
  if (initialized) return;
  initialized = true;

  const header = document.createElement('div');
  header.className = 'card-header';

  const titleWrap = document.createElement('div');
  titleWrap.className = 'card-title';
  const icoSpan = document.createElement('span');
  icoSpan.className = 'card-title-ico';
  icoSpan.append(createIcon('spark'));
  titleTextEl = document.createElement('span');
  titleWrap.append(icoSpan, titleTextEl);

  const headerRight = document.createElement('div');
  headerRight.className = 'card-header-right';
  badgesEl = document.createElement('div');
  badgesEl.className = 'card-badges';
  closeBtnEl = document.createElement('button');
  closeBtnEl.className = 'icon-btn';
  closeBtnEl.type = 'button';
  closeBtnEl.setAttribute('aria-label', 'Close');
  closeBtnEl.append(createIcon('close'));
  closeBtnEl.addEventListener('click', () => {
    void getCurrentWindow().close().catch(() => {});
  });
  headerRight.append(badgesEl, closeBtnEl);
  header.append(titleWrap, headerRight);

  const sessionBar = document.createElement('div');
  sessionBar.className = 'session-bar';
  const sessionLeft = document.createElement('span');
  sessionLeft.className = 'session-left';
  sessionDotEl = document.createElement('span');
  sessionDotEl.className = 'dot dot-sm';
  sessionTextEl = document.createElement('span');
  sessionTextEl.className = 'session-text';
  sessionLeft.append(sessionDotEl, sessionTextEl);
  modelTagEl = document.createElement('span');
  modelTagEl.className = 'model-tag mono';
  sessionBar.append(sessionLeft, modelTagEl);

  const providerRow = document.createElement('div');
  providerRow.className = 'provider-row';
  providerLabelEl = document.createElement('label');
  providerLabelEl.className = 'provider-label';
  providerLabelEl.htmlFor = 'sel-provider';
  selProviderEl = document.createElement('select');
  selProviderEl.id = 'sel-provider';
  providerRow.append(providerLabelEl, selProviderEl);

  bucketsEl = document.createElement('div');
  bucketsEl.className = 'buckets';

  errorBannerEl = document.createElement('div');
  errorBannerEl.className = 'error-note';
  errorBannerEl.hidden = true;

  const statsStrip = document.createElement('div');
  statsStrip.className = 'stats-strip';
  const makeStat = (): [HTMLDivElement, HTMLDivElement, HTMLDivElement] => {
    const box = document.createElement('div');
    const k = document.createElement('div');
    k.className = 'stat-k';
    const v = document.createElement('div');
    v.className = 'stat-v num';
    box.append(k, v);
    return [box, k, v];
  };
  const [boxToday, kt, vt] = makeStat();
  const [boxSess, ks, vs] = makeStat();
  const [boxCache, kc, vc] = makeStat();
  kTodayEl = kt;
  vTodayEl = vt;
  kSessEl = ks;
  vSessEl = vs;
  kCacheEl = kc;
  vCacheEl = vc;
  statsStrip.append(boxToday, boxSess, boxCache);

  const toggles = document.createElement('div');
  toggles.className = 'toggles';

  const lblFollow = document.createElement('label');
  lblFollow.className = 'toggle-item';
  lblFollow.htmlFor = 'chk-follow';
  lblFollowEl = document.createElement('span');
  lblFollowEl.className = 'lbl';
  const [swFollow, chkFollow] = createSwitch('chk-follow');
  chkFollowEl = chkFollow;
  lblFollow.append(lblFollowEl, swFollow);

  const lblAutostart = document.createElement('label');
  lblAutostart.className = 'toggle-item';
  lblAutostart.htmlFor = 'chk-autostart';
  lblAutostartEl = document.createElement('span');
  lblAutostartEl.className = 'lbl';
  const [swAuto, chkAuto] = createSwitch('chk-autostart');
  chkAutostartEl = chkAuto;
  lblAutostart.append(lblAutostartEl, swAuto);

  toggles.append(lblFollow, lblAutostart);

  const actions = document.createElement('div');
  actions.className = 'actions';
  const btnHeatmapEl = document.createElement('button');
  btnHeatmapEl.className = 'primary';
  btnHeatmapEl.id = 'btn-heatmap';
  btnHeatmapTextEl = document.createElement('span');
  btnHeatmapEl.append(createIcon('grid'), btnHeatmapTextEl);

  const btnSettingsEl = document.createElement('button');
  btnSettingsEl.id = 'btn-settings';
  btnSettingsTextEl = document.createElement('span');
  btnSettingsEl.append(createIcon('sliders'), btnSettingsTextEl);
  actions.append(btnHeatmapEl, btnSettingsEl);

  const actionsUtil = document.createElement('div');
  actionsUtil.className = 'actions-util';
  patsEl = document.createElement('span');
  patsEl.className = 'pats-label num';

  const utilBtns = document.createElement('span');
  utilBtns.className = 'util-btns';

  const btnRefreshEl = document.createElement('button');
  btnRefreshEl.className = 'ghost';
  btnRefreshEl.id = 'btn-refresh';
  btnRefreshTextEl = document.createElement('span');
  btnRefreshEl.append(createIcon('refresh'), btnRefreshTextEl);

  const btnQuitEl = document.createElement('button');
  btnQuitEl.className = 'ghost danger';
  btnQuitEl.id = 'btn-quit';
  btnQuitTextEl = document.createElement('span');
  btnQuitEl.append(createIcon('close'), btnQuitTextEl);

  utilBtns.append(btnRefreshEl, btnQuitEl);
  actionsUtil.append(patsEl, utilBtns);

  cardEl.replaceChildren(
    header,
    sessionBar,
    providerRow,
    bucketsEl,
    errorBannerEl,
    statsStrip,
    toggles,
    actions,
    actionsUtil,
  );

  selProviderEl.addEventListener('change', async () => {
    const mode = selProviderEl.value;
    try {
      const updated = await invoke<TelemetryUpdatePayload>('set_quota_provider', { mode });
      snapshot = updated.snapshot;
      if (prefs) prefs.quotaProviderMode = mode;
      lastErrorBanner = '';
      patchView();
    } catch (err) {
      lastErrorBanner = String(err);
      patchView();
    }
  });

  chkFollowEl.addEventListener('change', async () => {
    if (!prefs) return;
    const prev = prefs.windowMode;
    prefs.windowMode = chkFollowEl.checked ? 'follow' : 'global';
    try {
      prefs = await invoke<PetPrefs>('update_prefs', { prefs });
      lastErrorBanner = '';
    } catch (err) {
      prefs.windowMode = prev;
      lastErrorBanner = String(err);
    }
    patchView();
  });

  chkAutostartEl.addEventListener('change', async () => {
    if (!prefs) return;
    const prev = prefs.autoStart;
    prefs.autoStart = chkAutostartEl.checked;
    try {
      prefs = await invoke<PetPrefs>('update_prefs', { prefs });
      lastErrorBanner = '';
    } catch (err) {
      prefs.autoStart = prev;
      chkAutostartEl.checked = prev;
      lastErrorBanner = String(err);
    }
    patchView();
  });

  btnHeatmapEl.addEventListener('click', async () => {
    await invoke('open_heatmap_window');
    await getCurrentWindow().close();
  });

  btnSettingsEl.addEventListener('click', async () => {
    await invoke('open_settings_window');
    await getCurrentWindow().close();
  });

  btnRefreshEl.addEventListener('click', async () => {
    const updated = await invoke<TelemetryUpdatePayload>('refresh_telemetry');
    snapshot = updated.snapshot;
    patchView();
  });

  btnQuitEl.addEventListener('click', () => {
    void invoke('quit_app');
  });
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
  const dot = document.createElement('span');
  dot.className = 'dot dot-sm';
  dot.style.backgroundColor = dotColor;
  const nameEl = document.createElement('span');
  nameEl.className = 'bucket-name';
  nameEl.textContent = label;
  left.append(dot, nameEl);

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
    const lSpan = document.createElement('span');
    lSpan.textContent = detailLeft;
    const rSpan = document.createElement('span');
    rSpan.textContent = detailRight;
    sub.append(lSpan, rSpan);
    item.append(sub);
  }

  return item;
}

function createQuotaNode(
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

function patchView() {
  if (!prefs || !snapshot) return;
  ensureSkeleton();

  const locale = resolveLocale(prefs.language);
  applyLocaleClass(locale);
  const L = t(locale);
  const q = snapshot.quota;
  const s = snapshot.session;

  titleTextEl.textContent = L.appTitle;
  closeBtnEl.setAttribute('aria-label', L.closeCard);
  closeBtnEl.title = L.closeCard;

  const badgeFrag = document.createDocumentFragment();
  if (snapshot.demoMode) {
    const b = document.createElement('span');
    b.className = 'chip warn';
    b.textContent = 'DEMO';
    badgeFrag.append(b);
  }
  if (q.stale || q.availability === 'cached') {
    const b = document.createElement('span');
    b.className = 'chip warn';
    const age = formatAge(q.fetchedAtMs, snapshot.tsMs, locale);
    const staleText = `${L.staleTag} · ${age}`;
    b.textContent = staleText;
    b.title = staleText;
    badgeFrag.append(b);
  } else {
    const planBadge = document.createElement('span');
    planBadge.className = 'chip';
    const planText = q.planLabel || q.providerLabel || 'Familiar';
    planBadge.textContent = planText;
    planBadge.title = planText;
    badgeFrag.append(planBadge);
  }
  badgesEl.replaceChildren(badgeFrag);

  if (s) {
    sessionDotEl.style.backgroundColor = resolveSourceColor(s.model || s.project);
    const sessionSummary = s.title ? `${s.project} · ${s.title}` : s.project;
    sessionTextEl.textContent = sessionSummary;
    sessionTextEl.title = `${sessionSummary} (${s.model})`;
    modelTagEl.textContent = s.model || '--';
    modelTagEl.hidden = !s.model;
  } else {
    sessionDotEl.style.backgroundColor = 'var(--muted)';
    sessionTextEl.textContent = L.noActiveSession;
    sessionTextEl.title = L.noActiveSession;
    modelTagEl.textContent = '';
    modelTagEl.hidden = true;
  }

  providerLabelEl.textContent = L.providerLabel;

  if (document.activeElement !== selProviderEl) {
    const optionsSig = [
      `auto:${L.providerAuto}`,
      ...snapshot.availableProviders.map((p) => `${p.id}:${p.available ? 1 : 0}:${p.label}`),
    ].join('|');
    if (selProviderEl.dataset.optionsSig !== optionsSig) {
      selProviderEl.dataset.optionsSig = optionsSig;
      const optFrag = document.createDocumentFragment();
      const autoOpt = document.createElement('option');
      autoOpt.value = 'auto';
      autoOpt.textContent = L.providerAuto;
      optFrag.append(autoOpt);
      for (const p of snapshot.availableProviders) {
        const opt = document.createElement('option');
        opt.value = p.id;
        opt.textContent = `${p.available ? '● ' : '○ '}${p.label}`;
        optFrag.append(opt);
      }
      selProviderEl.replaceChildren(optFrag);
    }
    selProviderEl.value = prefs.quotaProviderMode;
  }

  const displayMode = prefs.quotaDisplayMode ?? 'remaining';
  const bFrag = document.createDocumentFragment();
  if (q.buckets.length > 0) {
    for (const b of q.buckets.slice(0, 6)) {
      bFrag.append(createQuotaNode(b, locale, displayMode));
    }
  } else {
    const empty = document.createElement('div');
    empty.className = 'card-empty';
    empty.textContent = q.errorMessage || L.noQuotaData;
    bFrag.append(empty);
  }

  if (s && s.ctxMax > 0) {
    const ctxTone: ToneKind = s.ctxPct >= 80 ? 'crit' : s.ctxPct >= 55 ? 'warn' : 'info';
    const ctxParts = formatContextDisplay(s.ctxUsed, s.ctxMax, s.ctxPct, locale, displayMode);
    bFrag.append(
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
  bucketsEl.replaceChildren(bFrag);

  const shownError =
    lastErrorBanner || (q.buckets.length > 0 && q.errorMessage ? q.errorMessage : '');
  if (shownError) {
    errorBannerEl.textContent = shownError;
    errorBannerEl.hidden = false;
  } else {
    errorBannerEl.hidden = true;
    errorBannerEl.textContent = '';
  }

  kTodayEl.textContent = L.todayLabel;
  vTodayEl.textContent = formatTokens(snapshot.today.total);
  kSessEl.textContent = L.sessionLabel;
  vSessEl.textContent = s ? formatTokens(s.totalTokens) : '--';
  kCacheEl.textContent = L.cacheLabel;
  vCacheEl.textContent = s ? `${s.cacheHitPct.toFixed(0)}%` : '--';

  chkFollowEl.checked = prefs.windowMode === 'follow';
  lblFollowEl.textContent = L.followHost;
  chkAutostartEl.checked = prefs.autoStart;
  lblAutostartEl.textContent = L.autoStart;
  patsEl.textContent =
    locale === 'zh-CN' ? `摸头 ${prefs.patCount} 次` : `${prefs.patCount} ${L.pats}`;

  btnHeatmapTextEl.textContent = L.btnHeatmap;
  btnSettingsTextEl.textContent = L.btnSettings;
  btnRefreshTextEl.textContent = L.btnRefresh;
  btnQuitTextEl.textContent = L.btnQuit;
}

window.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    void getCurrentWindow().close();
  }
});

// Close popover automatically when clicking outside; cancel if focus returns quickly.
let blurCloseTimer: number | null = null;

function cancelBlurClose() {
  if (blurCloseTimer !== null) {
    window.clearTimeout(blurCloseTimer);
    blurCloseTimer = null;
  }
}

function scheduleBlurClose() {
  cancelBlurClose();
  blurCloseTimer = window.setTimeout(() => {
    blurCloseTimer = null;
    void getCurrentWindow().close().catch(() => {});
  }, 150);
}

void getCurrentWindow().onFocusChanged(({ payload: focused }) => {
  if (focused) {
    cancelBlurClose();
    return;
  }
  scheduleBlurClose();
});

window.addEventListener('focus', cancelBlurClose);
window.addEventListener('blur', scheduleBlurClose);

async function init() {
  const boot = await invoke<BootstrapPayload>('get_bootstrap');
  prefs = boot.prefs;
  snapshot = boot.snapshot;
  patchView();

  await listen<TelemetryUpdatePayload>('familiar://telemetry', (ev) => {
    snapshot = ev.payload.snapshot;
    patchView();
  });
  await listen<PetPrefs>('familiar://prefs-changed', (ev) => {
    prefs = ev.payload;
    patchView();
  });
}

void init();

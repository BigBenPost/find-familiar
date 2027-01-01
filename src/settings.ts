import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { open } from '@tauri-apps/plugin-dialog';
import {
  applyLocaleClass,
  escapeHtml,
  formatSourceLabel,
  resolvePackAssetUrl,
  resolveSourceColor,
} from './shared/format';
import { resolveLocale, t } from './shared/i18n';
import type {
  BootstrapPayload,
  CharacterPack,
  CharacterPackSummary,
  PackChangedPayload,
  PetPrefs,
  SourceHealth,
  TelemetrySnapshot,
  TelemetryUpdatePayload,
} from './shared/types';

const appEl = document.getElementById('app') as HTMLDivElement;

let prefs: PetPrefs | null = null;
let pack: CharacterPack | null = null;
let packRootDir: string | null = null;
let availablePacks: CharacterPackSummary[] = [];
let snapshot: TelemetrySnapshot | null = null;
let supportsHideFromDock = false;
let activeTab: 'appearance' | 'dialogues' | 'sources' = 'appearance';
let toastTimer: number | null = null;
let activeErrorToast = '';
let cqcmdDirty = false;
let cqcmdDraft = '';

function flashToast(message?: string, isError = false) {
  const el = document.getElementById('save-toast');
  if (!el || !prefs) return;
  const L = t(resolveLocale(prefs.language));
  const text = message ?? (isError ? L.saveFailed : L.saveApplied);
  activeErrorToast = isError ? text : '';
  el.textContent = text;
  el.classList.toggle('error', isError);
  el.classList.add('show');
  if (toastTimer !== null) window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => {
    el.classList.remove('show');
    if (isError) activeErrorToast = '';
  }, isError ? 4000 : 1400);
}

async function persist(): Promise<boolean> {
  if (!prefs) return false;
  try {
    prefs = await invoke<PetPrefs>('update_prefs', { prefs });
    flashToast();
    return true;
  } catch (err) {
    flashToast(String(err), true);
    return false;
  }
}

function playPreviewSound() {
  if (!prefs || !pack || prefs.soundSet === 'off') return;
  const set = pack.sounds[prefs.soundSet] ?? pack.sounds.dragon;
  if (!set?.release) return;
  const audio = new Audio(resolvePackAssetUrl(pack.id, set.release, packRootDir));
  audio.volume = prefs.volume;
  void audio.play().catch(() => {});
}

function localizedHealthStatus(status: SourceHealth['status'], L: ReturnType<typeof t>): string {
  switch (status) {
    case 'ready':
      return L.statusReady;
    case 'missing':
      return L.statusMissing;
    case 'disabled':
      return L.statusDisabled;
    case 'error':
      return L.statusError;
  }
}

function switchRowHtml(
  id: string,
  label: string,
  checked: boolean,
  help = '',
  first = false,
): string {
  const helpHtml = help ? `<span class="form-help">${escapeHtml(help)}</span>` : '';
  return `
    <div class="form-row${first ? ' first' : ''}">
      <div class="form-label-col">
        <label class="form-label" for="${id}">${escapeHtml(label)}</label>
        ${helpHtml}
      </div>
      <div class="form-ctrl">
        <label class="switch" for="${id}">
          <input type="checkbox" id="${id}"${checked ? ' checked' : ''} />
          <span class="switch-slider"></span>
        </label>
      </div>
    </div>
  `;
}

function renderHealthGrid(healthList: SourceHealth[]) {
  const grid = document.getElementById('health-grid');
  if (!grid || !prefs) return;
  const L = t(resolveLocale(prefs.language));
  const frag = document.createDocumentFragment();
  for (const h of healthList) {
    const item = document.createElement('div');
    item.className = 'health-item';
    if (h.message) item.title = h.message;

    const top = document.createElement('div');
    top.className = 'health-top';

    const left = document.createElement('span');
    left.className = 'health-left';
    const dot = document.createElement('span');
    dot.className = 'dot dot-sm';
    dot.style.backgroundColor = resolveSourceColor(`${h.id} ${h.label}`);
    const name = document.createElement('span');
    name.className = 'health-name';
    name.textContent = h.label;
    left.append(dot, name);

    const cls = h.status === 'ready' ? 'ok' : h.status === 'error' ? 'crit' : 'muted';
    const status = document.createElement('span');
    status.className = `health-status ${cls}`;
    status.textContent = localizedHealthStatus(h.status, L);
    top.append(left, status);

    const meta = document.createElement('div');
    meta.className = 'health-meta num';
    const kind = document.createElement('span');
    kind.textContent = h.id;
    const count = document.createElement('span');
    count.textContent = `${h.recordCount.toLocaleString()} ${L.rowsUnit}`;
    meta.append(kind, count);

    item.append(top, meta);
    frag.append(item);
  }
  grid.replaceChildren(frag);
}

function syncNonFocusedControls() {
  if (!prefs) return;
  const active = document.activeElement;
  const setVal = (id: string, val: string) => {
    const el = document.getElementById(id) as HTMLInputElement | HTMLSelectElement | null;
    if (el && el !== active) el.value = val;
  };
  const setChk = (id: string, checked: boolean) => {
    const el = document.getElementById(id) as HTMLInputElement | null;
    if (el && el !== active) el.checked = checked;
  };

  setVal('f-lang', prefs.language);
  setVal('f-size', String(prefs.size));
  const vSize = document.getElementById('v-size');
  if (vSize) vSize.textContent = `${prefs.size}px`;
  setVal('f-opacity', String(Math.round(prefs.opacity * 100)));
  const vOp = document.getElementById('v-opacity');
  if (vOp) vOp.textContent = `${Math.round(prefs.opacity * 100)}%`;
  setVal('f-mode', prefs.windowMode);
  setVal('f-procs', prefs.followProcessNames.join(', '));
  setVal('f-corner', prefs.dockCorner);
  setChk('f-snap', prefs.snapToCorners);
  setChk('f-quota-display', (prefs.quotaDisplayMode ?? 'remaining') === 'remaining');
  setChk('f-autostart', prefs.autoStart);
  setChk('f-hidedock', prefs.hideFromDock);
  setVal('f-autohide', String(prefs.bubbleAutoHideSec));
  setVal('f-sound', prefs.soundSet);
  setVal('f-vol', String(Math.round(prefs.volume * 100)));
  const vVol = document.getElementById('v-vol');
  if (vVol) vVol.textContent = `${Math.round(prefs.volume * 100)}%`;
  setChk('f-turncost', prefs.turnCostBubble);
  setChk('f-egg', prefs.completionEasterEgg);
  setVal('f-pack', prefs.packId);
  setVal('f-qmode', prefs.quotaProviderMode);
  setVal('f-tok-budget', String(prefs.monthlyTokenBudgetMillions));
  setVal('f-usd-budget', String(prefs.monthlyUsdBudget));
  setVal('f-cursor-limit', String(prefs.cursorFallbackUsdLimit));
  setVal('f-src-filter', prefs.sourceFilter);
  setVal('f-tz', prefs.timezone);
  setChk('u-dock', prefs.enabledUsageSources.usageDockSqlite);
  setChk('u-agy', prefs.enabledUsageSources.agyLocalLive);
  setChk('u-cursor', prefs.enabledUsageSources.cursorMonitorJson);
  setChk('u-legacy', prefs.enabledUsageSources.legacyUsageJson);
  setChk('u-custom', prefs.enabledUsageSources.customUsageJson);
  setVal('p-dock', prefs.paths.usageDockHome);
  setVal('p-agy', prefs.paths.antigravityHome);
  setVal('p-cli', prefs.paths.agyCliStateFile);
  setVal('p-cursor', prefs.paths.cursorMonitorHome);
  setVal('p-legacy', prefs.paths.legacyJsonPath);
  setVal('p-cqjson', prefs.paths.customQuotaJsonPath);
  if (!cqcmdDirty) {
    setVal('p-cqcmd', prefs.paths.customQuotaCommand);
  }
  setVal('p-cujson', prefs.paths.customUsageJsonPath);
}

function render() {
  if (!prefs || !snapshot) return;
  const locale = resolveLocale(prefs.language);
  applyLocaleClass(locale);
  const L = t(locale);

  let bodyHtml = '';

  if (activeTab === 'appearance') {
    bodyHtml = `
      <div class="section">
        <div class="section-head"><span class="eyebrow">${escapeHtml(L.secDisplay)}</span></div>
        <div class="form-row first">
          <div class="form-label-col"><label class="form-label" for="f-lang">${escapeHtml(L.language)}</label></div>
          <div class="form-ctrl">
            <select id="f-lang">
              <option value="auto"${prefs.language === 'auto' ? ' selected' : ''}>${escapeHtml(L.langAuto)}</option>
              <option value="en"${prefs.language === 'en' ? ' selected' : ''}>English</option>
              <option value="zh-CN"${prefs.language === 'zh-CN' ? ' selected' : ''}>简体中文</option>
            </select>
          </div>
        </div>
        <div class="form-row">
          <div class="form-label-col"><label class="form-label" for="f-size">${escapeHtml(L.size)}</label></div>
          <div class="form-ctrl">
            <div class="range-track-wrap">
              <input type="range" id="f-size" min="72" max="220" value="${prefs.size}" />
              <span class="num val-readout" id="v-size">${prefs.size}px</span>
            </div>
          </div>
        </div>
        <div class="form-row">
          <div class="form-label-col"><label class="form-label" for="f-opacity">${escapeHtml(L.opacity)}</label></div>
          <div class="form-ctrl">
            <div class="range-track-wrap">
              <input type="range" id="f-opacity" min="35" max="100" value="${Math.round(prefs.opacity * 100)}" />
              <span class="num val-readout" id="v-opacity">${Math.round(prefs.opacity * 100)}%</span>
            </div>
          </div>
        </div>
        <div class="form-row">
          <div class="form-label-col"><label class="form-label" for="f-mode">${escapeHtml(L.windowMode)}</label></div>
          <div class="form-ctrl">
            <select id="f-mode">
              <option value="global"${prefs.windowMode === 'global' ? ' selected' : ''}>${escapeHtml(L.modeGlobal)}</option>
              <option value="follow"${prefs.windowMode === 'follow' ? ' selected' : ''}>${escapeHtml(L.modeFollow)}</option>
            </select>
          </div>
        </div>
        <div class="form-row">
          <div class="form-label-col">
            <label class="form-label" for="f-procs">${escapeHtml(L.followProcesses)}</label>
            <span class="form-help">${escapeHtml(L.followProcessesHelp)}</span>
          </div>
          <div class="form-ctrl">
            <input type="text" id="f-procs" class="mono" value="${escapeHtml(prefs.followProcessNames.join(', '))}" />
          </div>
        </div>
        <div class="form-row">
          <div class="form-label-col"><label class="form-label" for="f-corner">${escapeHtml(L.dockCorner)}</label></div>
          <div class="form-ctrl">
            <select id="f-corner">
              <option value="bottom-right"${prefs.dockCorner === 'bottom-right' ? ' selected' : ''}>${escapeHtml(L.cornerBottomRight)}</option>
              <option value="bottom-left"${prefs.dockCorner === 'bottom-left' ? ' selected' : ''}>${escapeHtml(L.cornerBottomLeft)}</option>
              <option value="top-right"${prefs.dockCorner === 'top-right' ? ' selected' : ''}>${escapeHtml(L.cornerTopRight)}</option>
              <option value="top-left"${prefs.dockCorner === 'top-left' ? ' selected' : ''}>${escapeHtml(L.cornerTopLeft)}</option>
            </select>
          </div>
        </div>
        ${switchRowHtml('f-snap', L.snapCorners, prefs.snapToCorners, L.snapCornersHelp)}
        ${switchRowHtml('f-quota-display', L.quotaDisplayRemaining, (prefs.quotaDisplayMode ?? 'remaining') === 'remaining', L.quotaDisplayRemainingHelp)}
        ${switchRowHtml('f-autostart', L.autoStart, prefs.autoStart)}
        ${supportsHideFromDock ? switchRowHtml('f-hidedock', L.hideFromDock, prefs.hideFromDock) : ''}
      </div>

      <div class="section">
        <div class="section-head"><span class="eyebrow">${escapeHtml(L.secAudio)}</span></div>
        <div class="form-row first">
          <div class="form-label-col"><label class="form-label" for="f-autohide">${escapeHtml(L.autoHide)}</label></div>
          <div class="form-ctrl">
            <select id="f-autohide" class="num">
              <option value="0"${prefs.bubbleAutoHideSec === 0 ? ' selected' : ''}>${escapeHtml(L.never)}</option>
              <option value="5"${prefs.bubbleAutoHideSec === 5 ? ' selected' : ''}>5s</option>
              <option value="8"${prefs.bubbleAutoHideSec === 8 ? ' selected' : ''}>8s</option>
              <option value="15"${prefs.bubbleAutoHideSec === 15 ? ' selected' : ''}>15s</option>
              <option value="30"${prefs.bubbleAutoHideSec === 30 ? ' selected' : ''}>30s</option>
            </select>
          </div>
        </div>
        <div class="form-row">
          <div class="form-label-col"><label class="form-label" for="f-sound">${escapeHtml(L.soundSet)}</label></div>
          <div class="form-ctrl">
            <div class="inline-pair">
              <select id="f-sound">
                <option value="dragon"${prefs.soundSet === 'dragon' ? ' selected' : ''}>${escapeHtml(L.soundDragon)}</option>
                <option value="boing"${prefs.soundSet === 'boing' ? ' selected' : ''}>${escapeHtml(L.soundBoing)}</option>
                <option value="nya"${prefs.soundSet === 'nya' ? ' selected' : ''}>${escapeHtml(L.soundNya)}</option>
                <option value="duck"${prefs.soundSet === 'duck' ? ' selected' : ''}>${escapeHtml(L.soundDuck)}</option>
                <option value="off"${prefs.soundSet === 'off' ? ' selected' : ''}>${escapeHtml(L.soundOff)}</option>
              </select>
              <button id="btn-test-sound">${escapeHtml(L.testSound)}</button>
            </div>
          </div>
        </div>
        <div class="form-row">
          <div class="form-label-col"><label class="form-label" for="f-vol">${escapeHtml(L.volume)}</label></div>
          <div class="form-ctrl">
            <div class="range-track-wrap">
              <input type="range" id="f-vol" min="0" max="100" value="${Math.round(prefs.volume * 100)}" />
              <span class="num val-readout" id="v-vol">${Math.round(prefs.volume * 100)}%</span>
            </div>
          </div>
        </div>
        ${switchRowHtml('f-turncost', L.turnCostBubble, prefs.turnCostBubble, L.turnCostBubbleHelp)}
        ${switchRowHtml('f-egg', L.easterEgg, prefs.completionEasterEgg)}
      </div>
    `;
  } else if (activeTab === 'dialogues') {
    const packOptions = (availablePacks.length > 0
      ? availablePacks
      : [{ id: 'dragon-default', name: 'White-Haired Dragon Familiar', author: 'bschili', license: 'MIT', rootDir: '' }]
    )
      .map(
        (p) =>
          `<option value="${escapeHtml(p.id)}"${prefs!.packId === p.id ? ' selected' : ''}>${escapeHtml(p.name)} (${escapeHtml(p.license)})</option>`,
      )
      .join('');

    const slotMeta: Array<{ key: string; label: string }> = [
      { key: 'idle', label: L.slotIdle },
      { key: 'thinking', label: L.slotThinking },
      { key: 'poke', label: L.slotPoke },
      { key: 'grin', label: L.slotGrin },
      { key: 'wait', label: L.slotWait },
      { key: 'drag', label: L.slotDrag },
    ];
    const slotsHtml = slotMeta
      .map(({ key, label }, idx) => {
        const val = prefs!.customFrames[key] || '';
        const name = val ? val.split(/[\\/]/).pop() : L.frameDefault;
        const btnId = `btn-pick-${key}`;
        return `
          <div class="form-row${idx === 0 ? ' first' : ''}">
            <div class="form-label-col"><label class="form-label" for="${btnId}">${escapeHtml(label)}</label></div>
            <div class="form-ctrl">
              <div class="frame-ctrl">
                <span class="frame-name mono">${escapeHtml(name ?? '')}</span>
                <button id="${btnId}" class="btn-pick-frame" data-slot="${key}">${escapeHtml(L.pickImage)}</button>
              </div>
            </div>
          </div>`;
      })
      .join('');

    const dialoguesHtml = prefs.customDialogues
      .map(
        (line, idx) => `
          <div class="dialogue-item">
            <span>${escapeHtml(line)}</span>
            <button class="ghost danger btn-rm-dialogue" data-idx="${idx}">${escapeHtml(L.remove)}</button>
          </div>`,
      )
      .join('');

    const varPills = ['{quota_primary}', '{tokens_today}', '{cache_hit}', '{model}']
      .map((v) => `<button type="button" class="var-pill mono" data-var="${v}">${v}</button>`)
      .join('');

    bodyHtml = `
      <div class="section">
        <div class="section-head">
          <span class="eyebrow">${escapeHtml(L.characterPack)}</span>
          <button class="ghost" id="btn-reset-frames">${escapeHtml(L.resetFrames)}</button>
        </div>
        <div class="form-row first">
          <div class="form-label-col"><label class="form-label" for="f-pack">${escapeHtml(L.activePack)}</label></div>
          <div class="form-ctrl"><select id="f-pack">${packOptions}</select></div>
        </div>
        <div class="sub-eyebrow"><span class="eyebrow">${escapeHtml(L.customFrames)}</span></div>
        ${slotsHtml}
      </div>

      <div class="section">
        <div class="section-head"><span class="eyebrow">${escapeHtml(L.customDialogues)}</span></div>
        <div class="dialogue-add-row">
          <input type="text" id="f-new-dialogue" aria-label="${escapeHtml(L.customDialogues)}" placeholder="${escapeHtml(L.addDialoguePlaceholder)}" />
          <button class="primary" id="btn-add-dialogue">${escapeHtml(L.add)}</button>
        </div>
        <div class="var-pills">${varPills}</div>
        <div class="dialogue-list">${dialoguesHtml}</div>
      </div>
    `;
  } else {
    const providerOptions = [
      `<option value="auto"${prefs.quotaProviderMode === 'auto' ? ' selected' : ''}>${escapeHtml(L.providerAuto)}</option>`,
      ...snapshot.availableProviders.map(
        (p) =>
          `<option value="${escapeHtml(p.id)}"${prefs!.quotaProviderMode === p.id ? ' selected' : ''}>${escapeHtml(p.label)}</option>`,
      ),
    ].join('');

    const filterChoices = ['all', 'antigravity', 'cursor', 'claude', 'codex', 'dsh', 'opencode'];
    const filterOptions = filterChoices
      .map((s) => {
        const label = formatSourceLabel(s, L.sourceAll);
        return `<option value="${s}"${prefs!.sourceFilter === s ? ' selected' : ''}>${escapeHtml(label)}</option>`;
      })
      .join('');

    bodyHtml = `
      <div class="section">
        <div class="section-head"><span class="eyebrow">${escapeHtml(L.secQuota)}</span></div>
        <div class="form-row first">
          <div class="form-label-col"><label class="form-label" for="f-qmode">${escapeHtml(L.providerLabel)}</label></div>
          <div class="form-ctrl"><select id="f-qmode">${providerOptions}</select></div>
        </div>
        <div class="form-row">
          <div class="form-label-col"><label class="form-label" for="f-tok-budget">${escapeHtml(L.monthlyTokenBudget)}</label></div>
          <div class="form-ctrl">
            <div class="num-wrap">
              <input type="number" id="f-tok-budget" class="num" step="1" min="0" value="${prefs.monthlyTokenBudgetMillions}" />
              <span class="num-unit">M</span>
            </div>
          </div>
        </div>
        <div class="form-row">
          <div class="form-label-col"><label class="form-label" for="f-usd-budget">${escapeHtml(L.monthlyUsdBudget)}</label></div>
          <div class="form-ctrl">
            <div class="num-wrap">
              <input type="number" id="f-usd-budget" class="num" step="5" min="0" value="${prefs.monthlyUsdBudget}" />
              <span class="num-unit">USD</span>
            </div>
          </div>
        </div>
        <div class="form-row">
          <div class="form-label-col"><label class="form-label" for="f-cursor-limit">${escapeHtml(L.cursorFallbackLimit)}</label></div>
          <div class="form-ctrl">
            <div class="num-wrap">
              <input type="number" id="f-cursor-limit" class="num" step="10" min="0" value="${prefs.cursorFallbackUsdLimit}" />
              <span class="num-unit">USD</span>
            </div>
          </div>
        </div>
        <div class="form-row">
          <div class="form-label-col"><label class="form-label" for="f-src-filter">${escapeHtml(L.defaultSourceFilter)}</label></div>
          <div class="form-ctrl"><select id="f-src-filter">${filterOptions}</select></div>
        </div>
        <div class="form-row">
          <div class="form-label-col"><label class="form-label" for="f-tz">${escapeHtml(L.timezone)}</label></div>
          <div class="form-ctrl">
            <select id="f-tz">
              <option value="local"${prefs.timezone === 'local' ? ' selected' : ''}>${escapeHtml(L.tzLocal)}</option>
              <option value="UTC"${prefs.timezone === 'UTC' ? ' selected' : ''}>${escapeHtml(L.tzUtc)}</option>
              <option value="SGT"${prefs.timezone === 'SGT' ? ' selected' : ''}>${escapeHtml(L.tzSgt)}</option>
            </select>
          </div>
        </div>
      </div>

      <div class="section">
        <div class="section-head"><span class="eyebrow">${escapeHtml(L.usageSources)}</span></div>
        ${switchRowHtml('u-dock', L.srcDockLabel, prefs.enabledUsageSources.usageDockSqlite, '', true)}
        ${switchRowHtml('u-agy', L.srcAgyLabel, prefs.enabledUsageSources.agyLocalLive)}
        ${switchRowHtml('u-cursor', L.srcCursorLabel, prefs.enabledUsageSources.cursorMonitorJson)}
        ${switchRowHtml('u-legacy', L.srcLegacyLabel, prefs.enabledUsageSources.legacyUsageJson)}
        ${switchRowHtml('u-custom', L.srcCustomLabel, prefs.enabledUsageSources.customUsageJson)}
      </div>

      <div class="section">
        <div class="section-head"><span class="eyebrow">${escapeHtml(L.customPaths)}</span></div>
        <div class="form-row paths first">
          <div class="form-label-col"><label class="form-label" for="p-dock">${escapeHtml(L.pathDock)}</label></div>
          <div class="form-ctrl"><input type="text" id="p-dock" class="mono" placeholder="~/.agent-usage-dock" value="${escapeHtml(prefs.paths.usageDockHome)}" /></div>
        </div>
        <div class="form-row paths">
          <div class="form-label-col"><label class="form-label" for="p-agy">${escapeHtml(L.pathAgy)}</label></div>
          <div class="form-ctrl"><input type="text" id="p-agy" class="mono" placeholder="~/.gemini/antigravity" value="${escapeHtml(prefs.paths.antigravityHome)}" /></div>
        </div>
        <div class="form-row paths">
          <div class="form-label-col"><label class="form-label" for="p-cli">${escapeHtml(L.pathCli)}</label></div>
          <div class="form-ctrl"><input type="text" id="p-cli" class="mono" placeholder="${escapeHtml(L.phAuto)}" value="${escapeHtml(prefs.paths.agyCliStateFile)}" /></div>
        </div>
        <div class="form-row paths">
          <div class="form-label-col"><label class="form-label" for="p-cursor">${escapeHtml(L.pathCursor)}</label></div>
          <div class="form-ctrl"><input type="text" id="p-cursor" class="mono" placeholder="~/.cursor-usage-monitor" value="${escapeHtml(prefs.paths.cursorMonitorHome)}" /></div>
        </div>
        <div class="form-row paths">
          <div class="form-label-col"><label class="form-label" for="p-legacy">${escapeHtml(L.pathLegacy)}</label></div>
          <div class="form-ctrl"><input type="text" id="p-legacy" class="mono" placeholder="~/.ai-usage-monitor/usage.json" value="${escapeHtml(prefs.paths.legacyJsonPath)}" /></div>
        </div>
        <div class="form-row paths">
          <div class="form-label-col"><label class="form-label" for="p-cqjson">${escapeHtml(L.pathCustomQuotaJson)}</label></div>
          <div class="form-ctrl"><input type="text" id="p-cqjson" class="mono" placeholder="${escapeHtml(L.phCustomQuotaJson)}" value="${escapeHtml(prefs.paths.customQuotaJsonPath)}" /></div>
        </div>
        <div class="form-row paths">
          <div class="form-label-col"><label class="form-label" for="p-cqcmd">${escapeHtml(L.pathCustomQuotaCmd)}</label></div>
          <div class="form-ctrl">
            <div class="inline-pair">
              <input type="text" id="p-cqcmd" class="mono" placeholder="${escapeHtml(L.phCustomQuotaCmd)}" value="${escapeHtml(cqcmdDirty ? cqcmdDraft : prefs.paths.customQuotaCommand)}" />
              <button id="btn-apply-cqcmd">${escapeHtml(L.apply)}</button>
            </div>
          </div>
        </div>
        <div class="form-row paths">
          <div class="form-label-col"><label class="form-label" for="p-cujson">${escapeHtml(L.pathCustomUsageJson)}</label></div>
          <div class="form-ctrl"><input type="text" id="p-cujson" class="mono" placeholder="${escapeHtml(L.phCustomUsageJson)}" value="${escapeHtml(prefs.paths.customUsageJsonPath)}" /></div>
        </div>
        <div class="hint-text">${escapeHtml(L.customPathsHint)}</div>
      </div>

      <div class="section">
        <div class="section-head"><span class="eyebrow">${escapeHtml(L.sourceHealth)}</span></div>
        <div class="health-grid" id="health-grid"></div>
      </div>
    `;
  }

  appEl.innerHTML = `
    <div class="head">
      <h1 class="win-title">${escapeHtml(L.settingsTitle)}</h1>
      <span id="save-toast"${activeErrorToast ? ' class="error show"' : ''}>${escapeHtml(activeErrorToast || L.saveApplied)}</span>
    </div>
    <div class="tabs-wrap">
      <div class="segmented">
        <button class="tab-btn${activeTab === 'appearance' ? ' active' : ''}" data-tab="appearance">${escapeHtml(L.tabAppearance)}</button>
        <button class="tab-btn${activeTab === 'dialogues' ? ' active' : ''}" data-tab="dialogues">${escapeHtml(L.tabDialogues)}</button>
        <button class="tab-btn${activeTab === 'sources' ? ' active' : ''}" data-tab="sources">${escapeHtml(L.tabSources)}</button>
      </div>
    </div>
    ${bodyHtml}
  `;

  if (activeTab === 'sources') {
    renderHealthGrid(snapshot.sourceHealth);
  }

  appEl.querySelectorAll<HTMLButtonElement>('.tab-btn').forEach((b) => {
    b.addEventListener('click', () => {
      activeTab = (b.dataset.tab as typeof activeTab) ?? 'appearance';
      render();
    });
  });

  bindTabEvents();
}

function bindTabEvents() {
  if (!prefs) return;
  if (activeTab === 'appearance') {
    document.getElementById('f-lang')?.addEventListener('change', async (e) => {
      prefs!.language = (e.target as HTMLSelectElement).value as PetPrefs['language'];
      await persist();
      render();
    });
    document.getElementById('f-size')?.addEventListener('input', async (e) => {
      prefs!.size = Number((e.target as HTMLInputElement).value);
      const v = document.getElementById('v-size');
      if (v) v.textContent = `${prefs!.size}px`;
      await persist();
    });
    document.getElementById('f-opacity')?.addEventListener('input', async (e) => {
      const pct = Number((e.target as HTMLInputElement).value);
      prefs!.opacity = pct / 100;
      const v = document.getElementById('v-opacity');
      if (v) v.textContent = `${pct}%`;
      await persist();
    });
    document.getElementById('f-mode')?.addEventListener('change', async (e) => {
      prefs!.windowMode = (e.target as HTMLSelectElement).value as PetPrefs['windowMode'];
      await persist();
    });
    document.getElementById('f-procs')?.addEventListener('change', async (e) => {
      prefs!.followProcessNames = (e.target as HTMLInputElement).value
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean);
      await persist();
    });
    document.getElementById('f-corner')?.addEventListener('change', async (e) => {
      prefs!.dockCorner = (e.target as HTMLSelectElement).value as PetPrefs['dockCorner'];
      await persist();
    });
    document.getElementById('f-snap')?.addEventListener('change', async (e) => {
      prefs!.snapToCorners = (e.target as HTMLInputElement).checked;
      await persist();
    });
    document.getElementById('f-quota-display')?.addEventListener('change', async (e) => {
      prefs!.quotaDisplayMode = (e.target as HTMLInputElement).checked ? 'remaining' : 'used';
      await persist();
    });
    document.getElementById('f-autostart')?.addEventListener('change', async (e) => {
      const input = e.target as HTMLInputElement;
      const prev = prefs!.autoStart;
      prefs!.autoStart = input.checked;
      const ok = await persist();
      if (!ok) {
        prefs!.autoStart = prev;
        input.checked = prev;
      }
    });
    document.getElementById('f-hidedock')?.addEventListener('change', async (e) => {
      prefs!.hideFromDock = (e.target as HTMLInputElement).checked;
      await persist();
    });
    document.getElementById('f-autohide')?.addEventListener('change', async (e) => {
      prefs!.bubbleAutoHideSec = Number((e.target as HTMLSelectElement).value);
      await persist();
    });
    document.getElementById('f-sound')?.addEventListener('change', async (e) => {
      prefs!.soundSet = (e.target as HTMLSelectElement).value as PetPrefs['soundSet'];
      await persist();
    });
    document.getElementById('btn-test-sound')?.addEventListener('click', playPreviewSound);
    document.getElementById('f-vol')?.addEventListener('input', async (e) => {
      const pct = Number((e.target as HTMLInputElement).value);
      prefs!.volume = pct / 100;
      const v = document.getElementById('v-vol');
      if (v) v.textContent = `${pct}%`;
      await persist();
    });
    document.getElementById('f-turncost')?.addEventListener('change', async (e) => {
      prefs!.turnCostBubble = (e.target as HTMLInputElement).checked;
      await persist();
    });
    document.getElementById('f-egg')?.addEventListener('change', async (e) => {
      prefs!.completionEasterEgg = (e.target as HTMLInputElement).checked;
      await persist();
    });
  } else if (activeTab === 'dialogues') {
    document.getElementById('f-pack')?.addEventListener('change', async (e) => {
      prefs!.packId = (e.target as HTMLSelectElement).value;
      await persist();
    });
    appEl.querySelectorAll<HTMLButtonElement>('.btn-pick-frame').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const slot = btn.dataset.slot;
        if (!slot) return;
        const selected = await open({
          multiple: false,
          filters: [{ name: 'Images', extensions: ['png', 'webp', 'jpg', 'jpeg', 'gif'] }],
        });
        if (typeof selected === 'string') {
          prefs!.customFrames[slot] = selected;
          await persist();
          render();
        }
      });
    });
    document.getElementById('btn-reset-frames')?.addEventListener('click', async () => {
      for (const k of Object.keys(prefs!.customFrames)) prefs!.customFrames[k] = '';
      await persist();
      render();
    });
    appEl.querySelectorAll<HTMLButtonElement>('.var-pill').forEach((pill) => {
      pill.addEventListener('click', () => {
        const inp = document.getElementById('f-new-dialogue') as HTMLInputElement | null;
        if (!inp || !pill.dataset.var) return;
        inp.value += pill.dataset.var;
        inp.focus();
      });
    });
    document.getElementById('btn-add-dialogue')?.addEventListener('click', async () => {
      const inp = document.getElementById('f-new-dialogue') as HTMLInputElement;
      const val = inp.value.trim();
      if (!val) return;
      if (!prefs!.customDialogues.includes(val)) {
        prefs!.customDialogues.push(val);
        await persist();
        render();
      }
    });
    appEl.querySelectorAll<HTMLButtonElement>('.btn-rm-dialogue').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const idx = Number(btn.dataset.idx);
        prefs!.customDialogues.splice(idx, 1);
        await persist();
        render();
      });
    });
  } else {
    document.getElementById('f-qmode')?.addEventListener('change', async (e) => {
      prefs!.quotaProviderMode = (e.target as HTMLSelectElement).value;
      await persist();
      await invoke('refresh_telemetry');
    });
    document.getElementById('f-tok-budget')?.addEventListener('change', async (e) => {
      prefs!.monthlyTokenBudgetMillions = Number((e.target as HTMLInputElement).value) || 0;
      await persist();
    });
    document.getElementById('f-usd-budget')?.addEventListener('change', async (e) => {
      prefs!.monthlyUsdBudget = Number((e.target as HTMLInputElement).value) || 0;
      await persist();
    });
    document.getElementById('f-cursor-limit')?.addEventListener('change', async (e) => {
      prefs!.cursorFallbackUsdLimit = Number((e.target as HTMLInputElement).value) || 0;
      await persist();
    });
    document.getElementById('f-src-filter')?.addEventListener('change', async (e) => {
      prefs!.sourceFilter = (e.target as HTMLSelectElement).value;
      await persist();
    });
    document.getElementById('f-tz')?.addEventListener('change', async (e) => {
      prefs!.timezone = (e.target as HTMLSelectElement).value as PetPrefs['timezone'];
      await persist();
    });

    const bindCheck = (id: string, key: keyof PetPrefs['enabledUsageSources']) => {
      document.getElementById(id)?.addEventListener('change', async (e) => {
        prefs!.enabledUsageSources[key] = (e.target as HTMLInputElement).checked;
        await persist();
      });
    };
    bindCheck('u-dock', 'usageDockSqlite');
    bindCheck('u-agy', 'agyLocalLive');
    bindCheck('u-cursor', 'cursorMonitorJson');
    bindCheck('u-legacy', 'legacyUsageJson');
    bindCheck('u-custom', 'customUsageJson');

    const bindPath = (id: string, key: keyof PetPrefs['paths']) => {
      document.getElementById(id)?.addEventListener('change', async (e) => {
        prefs!.paths[key] = (e.target as HTMLInputElement).value.trim();
        await persist();
      });
    };
    bindPath('p-dock', 'usageDockHome');
    bindPath('p-agy', 'antigravityHome');
    bindPath('p-cli', 'agyCliStateFile');
    bindPath('p-cursor', 'cursorMonitorHome');
    bindPath('p-legacy', 'legacyJsonPath');
    bindPath('p-cqjson', 'customQuotaJsonPath');
    bindPath('p-cujson', 'customUsageJsonPath');

    document.getElementById('p-cqcmd')?.addEventListener('input', (e) => {
      cqcmdDirty = true;
      cqcmdDraft = (e.target as HTMLInputElement).value;
    });
    document.getElementById('btn-apply-cqcmd')?.addEventListener('click', async () => {
      const inp = document.getElementById('p-cqcmd') as HTMLInputElement | null;
      if (!inp) return;
      try {
        prefs = await invoke<PetPrefs>('set_custom_quota_command', {
          command: inp.value.trim(),
        });
        cqcmdDirty = false;
        cqcmdDraft = '';
        inp.value = prefs.paths.customQuotaCommand;
        flashToast();
      } catch (err) {
        flashToast(String(err), true);
      }
    });
  }
}

async function init() {
  const boot = await invoke<BootstrapPayload>('get_bootstrap');
  prefs = boot.prefs;
  pack = boot.pack;
  packRootDir = boot.packRootDir;
  availablePacks = boot.availablePacks;
  snapshot = boot.snapshot;
  supportsHideFromDock = boot.supportsHideFromDock ?? false;
  render();

  await listen<PetPrefs>('familiar://prefs-changed', (ev) => {
    const langChanged = prefs?.language !== ev.payload.language;
    prefs = ev.payload;
    if (langChanged) {
      render();
    } else {
      syncNonFocusedControls();
    }
  });

  await listen<PackChangedPayload>('familiar://pack-changed', (ev) => {
    pack = ev.payload.pack;
    packRootDir = ev.payload.packRootDir;
  });

  await listen<TelemetryUpdatePayload>('familiar://telemetry', (ev) => {
    snapshot = ev.payload.snapshot;
    if (activeTab === 'sources') {
      renderHealthGrid(snapshot.sourceHealth);
    }
  });
}

void init();

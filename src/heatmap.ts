import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import {
  applyLocaleClass,
  escapeHtml,
  formatSourceLabel,
  formatTokens,
  resolveSourceColor,
} from './shared/format';
import { resolveLocale, t } from './shared/i18n';
import type { BootstrapPayload, DailyRow, DailyTokensReport, PetPrefs } from './shared/types';

const appEl = document.getElementById('app') as HTMLDivElement;
const tooltipEl = document.getElementById('tooltip') as HTMLDivElement;

const COLORS = ['rgba(255, 255, 255, 0.042)', '#2a2c4a', '#4a4585', '#7c74c9', '#c4b5ff'];

let prefs: PetPrefs | null = null;
let currentFilter = 'all';
let report: DailyTokensReport | null = null;

function pickLevel(value: number, maxVal: number): number {
  if (value <= 0 || maxVal <= 0) return 0;
  const ratio = value / maxVal;
  if (ratio < 0.16) return 1;
  if (ratio < 0.38) return 2;
  if (ratio < 0.68) return 3;
  return 4;
}

function buildHeatmapSvg(
  series: DailyRow[],
  dowText: [string, string, string],
  months: string[],
): string {
  const cell = 24;
  const gap = 7;
  const step = cell + gap;
  const leftPad = 40;
  const topPad = 24;

  const firstDate = series.length > 0 ? new Date(`${series[0].date}T00:00:00`) : new Date();
  const startDow = firstDate.getDay();
  const padded: (DailyRow | null)[] = [...Array(startDow).fill(null), ...series];
  const weeks = Math.ceil(padded.length / 7);
  const width = leftPad + weeks * step + 4;
  const height = topPad + 7 * step + 2;

  const maxVal = series.reduce((m, r) => Math.max(m, r.total), 0);

  let monthLabels = '';
  let seenMonth = '';
  let rects = '';

  for (let i = 0; i < padded.length; i++) {
    const row = padded[i];
    if (!row) continue;
    const col = Math.floor(i / 7);
    const dow = i % 7;
    const x = leftPad + col * step;
    const y = topPad + dow * step;
    const ym = row.date.slice(0, 7);
    const dayNum = Number(row.date.slice(8, 10));
    if (ym !== seenMonth && (dayNum <= 7 || i === startDow)) {
      seenMonth = ym;
      const mIdx = Math.max(0, Math.min(11, Number(row.date.slice(5, 7)) - 1));
      const mLabel = months[mIdx] ?? row.date.slice(5, 7);
      monthLabels += `<text x="${x}" y="14" fill="#a9a6b8" font-size="11" font-weight="500">${escapeHtml(mLabel)}</text>`;
    }
    const lv = pickLevel(row.total, maxVal);
    const emptyStroke = lv === 0 ? ' stroke="rgba(255,255,255,0.06)" stroke-width="1"' : '';
    rects += `<rect class="hm-cell" data-idx="${i - startDow}" x="${x}" y="${y}" width="${cell}" height="${cell}" rx="4.5" fill="${COLORS[lv]}"${emptyStroke}/>`;
  }

  const dowLabels = [
    { d: 1, label: dowText[0] },
    { d: 3, label: dowText[1] },
    { d: 5, label: dowText[2] },
  ]
    .map(
      ({ d, label }) =>
        `<text x="${leftPad - 10}" y="${topPad + d * step + cell / 2}" text-anchor="end" dominant-baseline="central" fill="#7b788d" font-size="10.5">${escapeHtml(label)}</text>`,
    )
    .join('');

  return `<svg viewBox="0 0 ${width} ${height}">${monthLabels}${dowLabels}${rects}</svg>`;
}

function buildTipRow(color: string, label: string, value: string): HTMLDivElement {
  const row = document.createElement('div');
  row.className = 'tip-row';
  const k = document.createElement('span');
  k.className = 'tip-row-k';
  const dot = document.createElement('span');
  dot.className = 'dot dot-sm';
  dot.style.backgroundColor = color;
  k.append(dot, document.createTextNode(label));
  const v = document.createElement('span');
  v.className = 'tip-row-v num';
  v.textContent = value;
  row.append(k, v);
  return row;
}

function render() {
  if (!prefs || !report) return;
  tooltipEl.style.display = 'none';
  const locale = resolveLocale(prefs.language);
  applyLocaleClass(locale);
  const L = t(locale);
  const months = L.monthsCsv.split(',');

  const sources = ['all', ...report.availableSources];
  const pillsHtml = sources
    .map((src) => {
      const active = currentFilter === src ? ' active' : '';
      const label = formatSourceLabel(src, L.sourceAll);
      const dot = src === 'all' ? '' : `<span class="dot dot-sm pill-dot" data-src="${escapeHtml(src)}"></span>`;
      return `<button class="pill${active}" data-src="${escapeHtml(src)}">${dot}<span>${escapeHtml(label)}</span></button>`;
    })
    .join('');

  const billedLine = (cents: number) => (cents > 0 ? ` · $${(cents / 100).toFixed(2)}` : '');
  const tzNote = report.timezone !== 'UTC' ? ` · ${L.legacyUtcNote}` : '';
  const activeCount = report.series.filter((r) => r.total > 0).length;
  const firstDate = report.series[0]?.date ?? '';
  const lastDate = report.series[report.series.length - 1]?.date ?? '';

  appEl.innerHTML = `
    <div class="hm-head-top">
      <div>
        <div class="eyebrow">${escapeHtml(L.heatmapEyebrow)}</div>
        <h1 class="win-title">${escapeHtml(L.heatmapTitle)}</h1>
        <div class="tz-sub">${escapeHtml(L.timezoneLabel)}: ${escapeHtml(report.timezone)}${escapeHtml(tzNote)}</div>
      </div>
      <div class="hm-range-label num">${escapeHtml(firstDate)} → ${escapeHtml(lastDate)}</div>
    </div>

    <div class="filter-pills">${pillsHtml}</div>

    <div class="summary-grid">
      <div class="kpi">
        <div class="eyebrow">${escapeHtml(L.todayLabel)}</div>
        <div class="kpi-value num">${formatTokens(report.today.total)}</div>
        <div class="kpi-sub num">${report.today.sessions} ${escapeHtml(L.sessionsShort)}${billedLine(report.today.billedCents)}</div>
      </div>
      <div class="kpi">
        <div class="eyebrow">${escapeHtml(L.summary7d)}</div>
        <div class="kpi-value num">${formatTokens(report.summary7d.total)}</div>
        <div class="kpi-sub num">${report.summary7d.activeDays}/7d · ${report.summary7d.cacheHitPct.toFixed(0)}% ${escapeHtml(L.cacheShort)}</div>
      </div>
      <div class="kpi">
        <div class="eyebrow">${escapeHtml(L.summary14d)}</div>
        <div class="kpi-value num">${formatTokens(report.summary14d.total)}</div>
        <div class="kpi-sub num">${report.summary14d.activeDays}/14d · ${report.summary14d.cacheHitPct.toFixed(0)}% ${escapeHtml(L.cacheShort)}</div>
      </div>
      <div class="kpi">
        <div class="eyebrow">${escapeHtml(L.summary30d)}</div>
        <div class="kpi-value num">${formatTokens(report.summary30d.total)}</div>
        <div class="kpi-sub num">${report.summary30d.activeDays}/30d${billedLine(report.summary30d.billedCents)}</div>
      </div>
    </div>

    <div class="heatmap-card">
      <div class="heatmap-wrap">${buildHeatmapSvg(report.series, [L.dowMon, L.dowWed, L.dowFri], months)}</div>
      <div class="legend num">
        <span>${activeCount} / ${report.series.length} ${escapeHtml(L.activeDays)}</span>
        <span class="legend-scale">
          <span>${escapeHtml(L.less)}</span>
          ${COLORS.map((_, idx) => `<span class="legend-swatch" data-level="${idx}"></span>`).join('')}
          <span>${escapeHtml(L.more)}</span>
        </span>
      </div>
    </div>
  `;

  appEl.querySelectorAll<HTMLSpanElement>('.pill-dot').forEach((el) => {
    el.style.backgroundColor = resolveSourceColor(el.dataset.src);
  });

  appEl.querySelectorAll<HTMLSpanElement>('.legend-swatch').forEach((el) => {
    const lv = Number(el.dataset.level ?? '0');
    el.style.backgroundColor = COLORS[lv] ?? COLORS[0];
  });

  appEl.querySelectorAll<HTMLButtonElement>('.pill').forEach((btn) => {
    btn.addEventListener('click', async () => {
      currentFilter = btn.dataset.src ?? 'all';
      await reloadReport();
    });
  });

  appEl.querySelectorAll<SVGRectElement>('.hm-cell').forEach((rect) => {
    rect.addEventListener('mouseenter', (e) => {
      const idx = Number(rect.dataset.idx);
      const row = report?.series[idx];
      if (!row) return;
      const denom = row.input + row.cached;
      const hit = denom > 0 ? ((row.cached * 100) / denom).toFixed(0) : '0';

      const frag = document.createDocumentFragment();
      const head = document.createElement('div');
      head.className = 'tip-head';
      const dEl = document.createElement('span');
      dEl.className = 'tip-date num';
      dEl.textContent = row.date;
      const sEl = document.createElement('span');
      sEl.className = 'tip-sess num';
      sEl.textContent = `${row.sessions} ${L.sessionsUnit}`;
      head.append(dEl, sEl);
      frag.append(head);

      const tot = document.createElement('div');
      tot.className = 'tip-total num';
      const unit = document.createElement('span');
      unit.className = 'tip-total-unit';
      unit.textContent = 'tokens';
      tot.append(document.createTextNode(formatTokens(row.total)), unit);
      frag.append(tot);

      frag.append(
        buildTipRow('var(--info)', L.tooltipIn, formatTokens(row.input)),
        buildTipRow('var(--accent)', `${L.tooltipCache} (${hit}%)`, formatTokens(row.cached)),
        buildTipRow('var(--ok)', L.tooltipOut, formatTokens(row.output)),
      );

      if (row.billedCents > 0) {
        const billed = document.createElement('div');
        billed.className = 'tip-billed';
        const bk = document.createElement('span');
        bk.textContent = L.tooltipBilled;
        const bv = document.createElement('span');
        bv.className = 'num';
        bv.textContent = `$${(row.billedCents / 100).toFixed(2)}`;
        billed.append(bk, bv);
        frag.append(billed);
      }

      tooltipEl.replaceChildren(frag);
      tooltipEl.style.display = 'block';
      const box = tooltipEl.getBoundingClientRect();
      const left = Math.min(window.innerWidth - box.width - 12, Math.max(12, e.clientX + 14));
      const top = e.clientY - box.height - 12 > 12 ? e.clientY - box.height - 12 : e.clientY + 14;
      tooltipEl.style.left = `${left}px`;
      tooltipEl.style.top = `${top}px`;
    });
    rect.addEventListener('mouseleave', () => {
      tooltipEl.style.display = 'none';
    });
  });
}

async function reloadReport() {
  report = await invoke<DailyTokensReport>('get_daily_tokens', {
    days: 126,
    sourceFilter: currentFilter,
  });
  render();
}

async function init() {
  const boot = await invoke<BootstrapPayload>('get_bootstrap');
  prefs = boot.prefs;
  currentFilter = prefs.sourceFilter || 'all';
  await reloadReport();

  await listen<PetPrefs>('familiar://prefs-changed', async (ev) => {
    prefs = ev.payload;
    await reloadReport();
  });

  await getCurrentWindow().onFocusChanged(({ payload: focused }) => {
    if (focused) {
      void reloadReport();
    }
  });
}

void init();

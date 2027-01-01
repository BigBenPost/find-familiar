import { convertFileSrc } from '@tauri-apps/api/core';
import type { PetVisualState, QuotaBucket, QuotaDisplayMode } from './types';

export function escapeHtml(s: string): string {
  return s
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

export function applyLocaleClass(locale: 'en' | 'zh-CN'): void {
  if (typeof document === 'undefined') return;
  document.documentElement.lang = locale;
  document.body?.classList.toggle('zh', locale === 'zh-CN');
}

export function formatTokens(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return '0';
  if (n >= 1_000_000_000) return `${(n / 1_000_000_000).toFixed(2)}B`;
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return String(Math.round(n));
}

function resolvePctPair(
  remPct: number | null,
  usedPct: number | null,
  usedVal: number | null,
  remVal: number | null,
  limitVal: number | null,
): { remPct: number | null; usedPct: number | null } {
  let rem = remPct;
  let used = usedPct;
  if (rem === null && used !== null) {
    rem = Math.max(0, Math.min(100, 100 - used));
  }
  if (used === null && rem !== null) {
    used = Math.max(0, Math.min(100, 100 - rem));
  }
  if (limitVal !== null && limitVal > 0) {
    if (rem === null && remVal !== null) {
      rem = Math.max(0, Math.min(100, (remVal * 100) / limitVal));
    }
    if (used === null && usedVal !== null) {
      used = Math.max(0, Math.min(100, (usedVal * 100) / limitVal));
    }
    if (rem === null && used !== null) {
      rem = Math.max(0, Math.min(100, 100 - used));
    }
    if (used === null && rem !== null) {
      used = Math.max(0, Math.min(100, 100 - rem));
    }
  }
  return { remPct: rem, usedPct: used };
}

function formatModePct(
  pct: number,
  decimals: number,
  locale: 'en' | 'zh-CN',
  displayMode: QuotaDisplayMode,
): string {
  const num = pct.toFixed(decimals);
  if (displayMode === 'used') {
    return locale === 'zh-CN' ? `已用 ${num}%` : `${num}% used`;
  }
  return locale === 'zh-CN' ? `剩余 ${num}%` : `${num}% left`;
}

export function formatBucketValue(
  b: QuotaBucket,
  locale: 'en' | 'zh-CN' = 'en',
  displayMode: QuotaDisplayMode = 'remaining',
): string {
  const suffix = b.resetText ? ` · ${b.resetText}` : '';
  if (b.unit === 'usd' && b.limitValue !== null) {
    const used =
      b.usedValue ??
      (b.remainingValue !== null ? Math.max(0, b.limitValue - b.remainingValue) : null);
    const remaining =
      b.remainingValue ?? (used !== null ? Math.max(0, b.limitValue - used) : null);
    const shownVal = displayMode === 'used' ? used : remaining;
    if (shownVal !== null) {
      const { remPct, usedPct } = resolvePctPair(
        b.remainingPct,
        b.usedPct,
        used,
        remaining,
        b.limitValue,
      );
      const shownPct = displayMode === 'used' ? usedPct : remPct;
      const pct = shownPct !== null ? ` (${formatModePct(shownPct, 0, locale, displayMode)})` : '';
      const detailLeft = `$${shownVal.toFixed(2)} / $${b.limitValue.toFixed(0)}`;
      const cleanSuffix =
        b.resetText && !isDuplicateAmountResetText(b.resetText, b.unit, detailLeft) ? suffix : '';
      return `${detailLeft}${pct}${cleanSuffix}`;
    }
  }
  if (b.unit === 'tokens' && b.limitValue !== null) {
    const used =
      b.usedValue ??
      (b.remainingValue !== null ? Math.max(0, b.limitValue - b.remainingValue) : null);
    const remaining =
      b.remainingValue ?? (used !== null ? Math.max(0, b.limitValue - used) : null);
    const shownVal = displayMode === 'used' ? used : remaining;
    if (shownVal !== null) {
      const { remPct, usedPct } = resolvePctPair(
        b.remainingPct,
        b.usedPct,
        used,
        remaining,
        b.limitValue,
      );
      const shownPct = displayMode === 'used' ? usedPct : remPct;
      const pct = shownPct !== null ? ` (${formatModePct(shownPct, 0, locale, displayMode)})` : '';
      const detailLeft = `${formatTokens(shownVal)} / ${formatTokens(b.limitValue)}`;
      const cleanSuffix =
        b.resetText && !isDuplicateAmountResetText(b.resetText, b.unit, detailLeft) ? suffix : '';
      return `${detailLeft}${pct}${cleanSuffix}`;
    }
  }
  if (b.unit === 'credits') {
    if (b.remainingValue !== null) {
      return `${Math.round(b.remainingValue)} credits${suffix}`;
    }
    if (b.remainingPct !== null) {
      return `${b.remainingPct.toFixed(1)}%${suffix}`;
    }
    return `--${suffix}`;
  }
  if (b.unit === 'info') {
    return b.resetText ?? '--';
  }
  const { remPct, usedPct } = resolvePctPair(b.remainingPct, b.usedPct, null, null, null);
  const shownPct = displayMode === 'used' ? usedPct : remPct;
  if (shownPct !== null) {
    return `${shownPct.toFixed(1)}%${suffix}`;
  }
  return `--${suffix}`;
}

export type ToneKind = 'ok' | 'warn' | 'crit' | 'info' | 'muted';

export interface BucketDisplayParts {
  pctText: string;
  detailLeft: string;
  detailRight: string;
  tone: ToneKind;
  dotColor: string;
}

export function resolveSourceColor(hint: string | null | undefined): string {
  const s = (hint ?? '').toLowerCase();
  if (s.includes('cursor')) return '#5cc6b6';
  if (s.includes('claude')) return '#ff8a5c';
  if (s.includes('codex') || s.includes('openai') || s.includes('gpt')) return '#b0a9c9';
  if (s.includes('dsh')) return '#6580ff';
  if (s.includes('opencode')) return '#ff9ecb';
  if (s.includes('gemini') || s.includes('antigravity') || s.includes('agy')) return '#c49bff';
  return '#ffc069';
}

const SOURCE_LABELS = new Map<string, string>([
  ['antigravity', 'Antigravity'],
  ['cursor', 'Cursor'],
  ['claude', 'Claude'],
  ['codex', 'Codex'],
  ['dsh', 'DSH'],
  ['opencode', 'OpenCode'],
]);

export function formatSourceLabel(slug: string, allLabel: string): string {
  if (slug === 'all') return allLabel;
  return SOURCE_LABELS.get(slug.toLowerCase()) ?? slug;
}

function isDuplicateAmountResetText(
  resetText: string,
  unit: QuotaBucket['unit'],
  detailLeft: string,
): boolean {
  const trimmed = resetText.trim();
  if (!trimmed) return false;
  if (detailLeft && trimmed === detailLeft) return true;
  if (unit === 'usd') {
    return /^\$[\d.,]+\s*\/\s*\$[\d.,]+/.test(trimmed);
  }
  if (unit === 'tokens') {
    return /^[\d.,]+\s*[kKmMbB]?\s*\/\s*[\d.,]+\s*[kKmMbB]\b/.test(trimmed);
  }
  return false;
}

export function pickBucketTone(remPct: number | null, status?: string): ToneKind {
  if (status === 'info' || remPct === null) return 'info';
  if (status === 'disabled') return 'muted';
  if (status === 'critical' || remPct <= 15) return 'crit';
  if (status === 'warning' || remPct <= 40) return 'warn';
  return 'ok';
}

export function formatBucketParts(
  b: QuotaBucket,
  locale: 'en' | 'zh-CN' = 'en',
  displayMode: QuotaDisplayMode = 'remaining',
): BucketDisplayParts {
  const used =
    b.limitValue !== null
      ? (b.usedValue ??
        (b.remainingValue !== null ? Math.max(0, b.limitValue - b.remainingValue) : null))
      : b.usedValue;
  const remaining =
    b.limitValue !== null
      ? (b.remainingValue ?? (used !== null ? Math.max(0, b.limitValue - used) : null))
      : b.remainingValue;
  const { remPct, usedPct } = resolvePctPair(
    b.remainingPct,
    b.usedPct,
    used,
    remaining,
    b.limitValue,
  );
  const tone = pickBucketTone(remPct, b.status);
  const dotColor = resolveSourceColor(`${b.group ?? ''} ${b.id} ${b.label}`);
  const rawReset = b.resetText?.trim() ?? '';
  const fmtReset = (detailLeft: string) =>
    rawReset && !isDuplicateAmountResetText(rawReset, b.unit, detailLeft) ? `↻ ${rawReset}` : '';

  if (b.unit === 'usd' && b.limitValue !== null) {
    const shownPct = displayMode === 'used' ? usedPct : remPct;
    const shownVal = displayMode === 'used' ? used : remaining;
    const pctText =
      shownPct !== null ? formatModePct(shownPct, 0, locale, displayMode) : '--';
    const detailLeft =
      shownVal !== null ? `$${shownVal.toFixed(2)} / $${b.limitValue.toFixed(0)}` : '';
    return { pctText, detailLeft, detailRight: fmtReset(detailLeft), tone, dotColor };
  }

  if (b.unit === 'tokens' && b.limitValue !== null) {
    const shownPct = displayMode === 'used' ? usedPct : remPct;
    const shownVal = displayMode === 'used' ? used : remaining;
    const pctText =
      shownPct !== null ? formatModePct(shownPct, 0, locale, displayMode) : '--';
    const detailLeft =
      shownVal !== null ? `${formatTokens(shownVal)} / ${formatTokens(b.limitValue)}` : '';
    return { pctText, detailLeft, detailRight: fmtReset(detailLeft), tone, dotColor };
  }

  if (b.unit === 'credits') {
    const pctText =
      b.remainingValue !== null
        ? `${Math.round(b.remainingValue)} cr`
        : b.remainingPct !== null
          ? `${b.remainingPct.toFixed(1)}%`
          : '--';
    return { pctText, detailLeft: '', detailRight: fmtReset(''), tone, dotColor };
  }

  if (b.unit === 'info') {
    return { pctText: b.resetText ?? '--', detailLeft: '', detailRight: '', tone, dotColor };
  }

  const shownPct = displayMode === 'used' ? usedPct : remPct;
  const pctText =
    shownPct !== null ? formatModePct(shownPct, 1, locale, displayMode) : '--';
  const detailLeft = b.group ?? '';
  return { pctText, detailLeft, detailRight: fmtReset(detailLeft), tone, dotColor };
}

export function formatTurnEndDelta(
  deltaPct: number,
  displayMode: QuotaDisplayMode = 'remaining',
): string {
  const sign = displayMode === 'used' ? '+' : '-';
  return `${sign}${Math.abs(deltaPct).toFixed(1)}%`;
}

export function pickTurnEndPrimaryBucket(buckets: QuotaBucket[]): QuotaBucket | undefined {
  return buckets.find((b) => b.windowMinutes === 300) ?? buckets[0];
}

export function getBucketBarPercent(
  b: QuotaBucket,
  displayMode: QuotaDisplayMode = 'remaining',
): number {
  const { remPct, usedPct } = resolvePctPair(
    b.remainingPct,
    b.usedPct,
    b.usedValue,
    b.remainingValue,
    b.limitValue,
  );
  const val = displayMode === 'used' ? (usedPct ?? 0) : (remPct ?? 0);
  return Math.max(0, Math.min(100, val));
}

export interface ContextDisplayParts {
  pctText: string;
  barPct: number;
  detailLeft: string;
}

export function formatContextDisplay(
  ctxUsed: number,
  ctxMax: number,
  ctxPct: number,
  locale: 'en' | 'zh-CN' = 'en',
  displayMode: QuotaDisplayMode = 'remaining',
): ContextDisplayParts {
  const clampedUsedPct = Math.max(0, Math.min(100, ctxPct));
  const remPct = Math.max(0, Math.min(100, 100 - clampedUsedPct));
  const shownPct = displayMode === 'used' ? clampedUsedPct : remPct;
  const shownTokens =
    displayMode === 'used' ? Math.max(0, ctxUsed) : Math.max(0, ctxMax - ctxUsed);
  return {
    pctText: formatModePct(shownPct, 1, locale, displayMode),
    barPct: shownPct,
    detailLeft: `${formatTokens(shownTokens)} / ${formatTokens(ctxMax)}`,
  };
}

export function formatAge(fetchedAtMs: number, nowMs: number, locale: 'en' | 'zh-CN'): string {
  const diffSec = Math.max(0, Math.floor((nowMs - fetchedAtMs) / 1000));
  if (diffSec < 60) {
    return locale === 'zh-CN' ? '刚刚' : 'just now';
  }
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) {
    return locale === 'zh-CN' ? `${mins} 分钟前` : `${mins}m ago`;
  }
  const hours = Math.floor(mins / 60);
  if (hours < 24) {
    return locale === 'zh-CN' ? `${hours} 小时前` : `${hours}h ago`;
  }
  const days = Math.floor(hours / 24);
  return locale === 'zh-CN' ? `${days} 天前` : `${days}d ago`;
}

/**
 * Picks up to `maxCount` buckets for the compact pet bubble, always ensuring the lowest-remaining
 * active bucket is included even if it sits beyond index `maxCount - 1`.
 */
export function selectBubbleBuckets(buckets: QuotaBucket[], maxCount = 4): QuotaBucket[] {
  if (buckets.length <= maxCount) return buckets;
  const shown = buckets.slice(0, maxCount);
  let lowestIdx = -1;
  let lowestPct = Infinity;
  for (let i = 0; i < buckets.length; i++) {
    const b = buckets[i];
    if (b.status === 'disabled' || b.status === 'info' || b.remainingPct === null) continue;
    if (b.remainingPct < lowestPct) {
      lowestPct = b.remainingPct;
      lowestIdx = i;
    }
  }
  if (lowestIdx >= maxCount) {
    shown[maxCount - 1] = buckets[lowestIdx];
  }
  return shown;
}

export function formatAlertPill(
  visual: Pick<PetVisualState, 'alertBadge' | 'alertLevel' | 'alertRemainingPct' | 'alertIsUsd'>,
  _locale: 'en' | 'zh-CN' = 'en',
  displayMode: QuotaDisplayMode = 'remaining',
): string | null {
  if (!visual.alertLevel) return null;
  if (typeof visual.alertRemainingPct === 'number' && Number.isFinite(visual.alertRemainingPct)) {
    const pct =
      displayMode === 'used'
        ? Math.max(0, Math.min(100, 100 - visual.alertRemainingPct))
        : Math.max(0, Math.min(100, visual.alertRemainingPct));
    return `${pct.toFixed(0)}%`;
  }
  return visual.alertBadge;
}

export function pickQuotaColor(remPct: number | null, status?: string): string {
  if (status === 'info' || remPct === null) return '#7c9cff';
  if (status === 'disabled') return '#7b788d';
  if (status === 'critical' || remPct <= 15) return '#ff6b7a';
  if (status === 'warning' || remPct <= 40) return '#ffc069';
  return '#6ee7b7';
}

export function pickContextColor(ctxPct: number): string {
  if (ctxPct >= 80) return '#ff6b7a';
  if (ctxPct >= 55) return '#ffc069';
  return '#7c9cff';
}

export function joinAssetPath(rootDir: string, relPath: string): string {
  const cleanRel = relPath.replace(/^[/\\]+/, '');
  const trimmedRoot = rootDir.replace(/[/\\]+$/, '');
  const sep = trimmedRoot.includes('\\') ? '\\' : '/';
  const normalizedRel = sep === '\\' ? cleanRel.replace(/\//g, '\\') : cleanRel;
  return `${trimmedRoot}${sep}${normalizedRel}`;
}

export function resolvePackAssetUrl(
  packId: string,
  relPath: string,
  packRootDir?: string | null,
): string {
  const clean = relPath.replace(/^\/+/, '');
  if (packRootDir && packRootDir.trim().length > 0) {
    try {
      return convertFileSrc(joinAssetPath(packRootDir.trim(), clean));
    } catch {
      // Fallback to bundled route when convertFileSrc is unavailable (e.g. unit tests).
    }
  }
  return `/packs/${encodeURIComponent(packId)}/${clean}`;
}

export function resolveImageSource(
  customPath: string | undefined,
  packId: string,
  relPath: string,
  packRootDir?: string | null,
): string {
  if (customPath && customPath.trim().length > 0) {
    try {
      return convertFileSrc(customPath.trim());
    } catch {
      return resolvePackAssetUrl(packId, relPath, packRootDir);
    }
  }
  return resolvePackAssetUrl(packId, relPath, packRootDir);
}

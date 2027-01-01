import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

async function loadTsModule(relPath, mocks = {}) {
  const fullPath = path.join(ROOT, relPath);
  let source = fs.readFileSync(fullPath, 'utf8');
  for (const [spec, replacement] of Object.entries(mocks)) {
    const escaped = spec.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    source = source.replace(
      new RegExp(`from\\s+['"]${escaped}['"]`, 'g'),
      `from '${replacement}'`,
    );
  }
  const transpiled = ts.transpileModule(source, {
    compilerOptions: {
      module: ts.ModuleKind.ESNext,
      target: ts.ScriptTarget.ES2022,
    },
  });
  const dataUrl = `data:text/javascript;base64,${Buffer.from(transpiled.outputText, 'utf8').toString('base64')}`;
  return import(dataUrl);
}

const tauriCoreMockUrl = `data:text/javascript;base64,${Buffer.from(
  'export function convertFileSrc(p) { return "asset://localhost/" + encodeURIComponent(p); }',
  'utf8',
).toString('base64')}`;

test('escapeHtml escapes quotes, apostrophes, and HTML brackets (#84)', async () => {
  const fmt = await loadTsModule('src/shared/format.ts', {
    '@tauri-apps/api/core': tauriCoreMockUrl,
  });
  const escaped = fmt.escapeHtml(`a"b'c<d>e&f`);
  assert.equal(escaped, 'a&quot;b&#39;c&lt;d&gt;e&amp;f');
});

test('formatBucketValue formats USD, tokens, percent, and credits in remaining (default) and used modes (#101)', async () => {
  const fmt = await loadTsModule('src/shared/format.ts', {
    '@tauri-apps/api/core': tauriCoreMockUrl,
  });
  const usdBucket = {
    id: 'cursor-cycle-spend',
    label: 'Cursor',
    remainingPct: 16,
    usedPct: 84,
    unit: 'usd',
    usedValue: 422.31,
    limitValue: 500,
    remainingValue: 77.69,
    windowMinutes: 43200,
    resetAtMs: null,
    resetText: '1d 20h',
    status: 'warning',
    group: 'Cursor',
  };
  assert.equal(fmt.formatBucketValue(usdBucket, 'en'), '$77.69 / $500 (16% left) · 1d 20h');
  assert.equal(fmt.formatBucketValue(usdBucket, 'zh-CN'), '$77.69 / $500 (剩余 16%) · 1d 20h');
  assert.equal(fmt.getBucketBarPercent(usdBucket), 16);
  assert.equal(fmt.formatBucketValue(usdBucket, 'en', 'used'), '$422.31 / $500 (84% used) · 1d 20h');
  assert.equal(fmt.formatBucketValue(usdBucket, 'zh-CN', 'used'), '$422.31 / $500 (已用 84%) · 1d 20h');
  assert.equal(fmt.getBucketBarPercent(usdBucket, 'used'), 84);

  const percentBucket = {
    id: 'gemini-5h',
    label: 'Gemini 5h',
    remainingPct: 72.5,
    usedPct: 27.5,
    unit: 'percent',
    usedValue: null,
    limitValue: null,
    remainingValue: null,
    windowMinutes: 300,
    resetAtMs: null,
    resetText: '3h 10m',
    status: 'ok',
    group: 'Gemini',
  };
  assert.equal(fmt.getBucketBarPercent(percentBucket), 72.5);
  assert.equal(fmt.getBucketBarPercent(percentBucket, 'used'), 27.5);

  const ctxRem = fmt.formatContextDisplay(365_800, 1_000_000, 36.58, 'zh-CN', 'remaining');
  assert.equal(ctxRem.pctText, '剩余 63.4%');
  assert.equal(ctxRem.detailLeft, '634.2K / 1.00M');
  assert.ok(Math.abs(ctxRem.barPct - 63.42) < 1e-4);

  const ctxUsed = fmt.formatContextDisplay(365_800, 1_000_000, 36.58, 'en', 'used');
  assert.equal(ctxUsed.pctText, '36.6% used');
  assert.equal(ctxUsed.detailLeft, '365.8K / 1.00M');
  assert.ok(Math.abs(ctxUsed.barPct - 36.58) < 1e-4);

  const credits = fmt.formatBucketValue({
    id: 'credits',
    label: 'Prompt Credits',
    remainingPct: null,
    usedPct: null,
    unit: 'credits',
    usedValue: null,
    limitValue: null,
    remainingValue: 450,
    windowMinutes: null,
    resetAtMs: null,
    resetText: null,
    status: 'info',
    group: null,
  });
  assert.equal(credits, '450 credits');
});

test('selectBubbleBuckets defaults to 4 and keeps lowest active bucket visible (#9)', async () => {
  const fmt = await loadTsModule('src/shared/format.ts', {
    '@tauri-apps/api/core': tauriCoreMockUrl,
  });
  const buckets = [
    { id: '3p-5h', remainingPct: 90, status: 'ok' },
    { id: '3p-weekly', remainingPct: 80, status: 'ok' },
    { id: 'cursor-cycle', remainingPct: 75, status: 'ok' },
    { id: 'gemini-5h', remainingPct: 70, status: 'ok' },
    { id: 'gemini-weekly', remainingPct: 12, status: 'critical' },
  ];
  const selected = fmt.selectBubbleBuckets(buckets);
  assert.equal(selected.length, 4);
  assert.ok(selected.some((b) => b.id === 'gemini-weekly'));
});

test('formatAlertPill follows global remaining/used display mode across all bucket units', async () => {
  const fmt = await loadTsModule('src/shared/format.ts', {
    '@tauri-apps/api/core': tauriCoreMockUrl,
  });
  const usdVisual = {
    alertBadge: '5%',
    alertLevel: 'critical',
    alertRemainingPct: 5.0,
    alertIsUsd: true,
  };
  assert.equal(fmt.formatAlertPill(usdVisual, 'en', 'remaining'), '5%');
  assert.equal(fmt.formatAlertPill(usdVisual, 'zh-CN', 'remaining'), '5%');
  assert.equal(fmt.formatAlertPill(usdVisual, 'en', 'used'), '95%');
  assert.equal(fmt.formatAlertPill(usdVisual, 'zh-CN', 'used'), '95%');

  const pctVisual = {
    alertBadge: '12%',
    alertLevel: 'critical',
    alertRemainingPct: 12.0,
    alertIsUsd: false,
  };
  assert.equal(fmt.formatAlertPill(pctVisual, 'en', 'remaining'), '12%');
  assert.equal(fmt.formatAlertPill(pctVisual, 'zh-CN', 'remaining'), '12%');
  assert.equal(fmt.formatAlertPill(pctVisual, 'en', 'used'), '88%');
  assert.equal(fmt.formatAlertPill(pctVisual, 'zh-CN', 'used'), '88%');
});

test('resolvePackAssetUrl uses convertFileSrc when user packRootDir is set (#51)', async () => {
  const fmt = await loadTsModule('src/shared/format.ts', {
    '@tauri-apps/api/core': tauriCoreMockUrl,
  });
  assert.equal(
    fmt.resolvePackAssetUrl('dragon-default', 'expressions/expression-01.png', null),
    '/packs/dragon-default/expressions/expression-01.png',
  );
  const customUrl = fmt.resolvePackAssetUrl(
    'my-pack',
    'expressions/e0.png',
    '/opt/find-familiar-packs/my-pack',
  );
  assert.ok(customUrl.startsWith('asset://localhost/'));
  assert.ok(
    decodeURIComponent(customUrl).endsWith('/opt/find-familiar-packs/my-pack/expressions/e0.png'),
  );
});

test('i18n covers both English and Simplified Chinese keys without blanks (#100)', async () => {
  const i18n = await loadTsModule('src/shared/i18n.ts');
  const en = i18n.t('en');
  const zh = i18n.t('zh-CN');
  for (const key of Object.keys(en)) {
    assert.ok(typeof zh[key] === 'string' && zh[key].length > 0, `Missing zh-CN key: ${key}`);
  }
  assert.notEqual(zh.cornerBottomRight, en.cornerBottomRight);
  assert.notEqual(zh.tooltipTotal, en.tooltipTotal);
});

test('no inline style="..." attributes in frontend TS templates so nonce style-src CSP passes (#74)', () => {
  const files = ['src/pet.ts', 'src/bubble.ts', 'src/card.ts', 'src/heatmap.ts', 'src/settings.ts'];
  for (const rel of files) {
    const content = fs.readFileSync(path.join(ROOT, rel), 'utf8');
    assert.equal(
      /style\s*=\s*["']/.test(content),
      false,
      `${rel} must not inject inline style="..." attributes via innerHTML`,
    );
  }
});

test('detached bubble telemetry refresh keeps timer, arms before IPC await, uses resizeOnly, and self-heals hover (#91)', () => {
  const bubbleTs = fs.readFileSync(path.join(ROOT, 'src/bubble.ts'), 'utf8');
  assert.match(bubbleTs, /await renderQuotaBubble\(false\)/);
  assert.match(bubbleTs, /if \(resetTimer\) \{\s*scheduleAutoHide\(/);
  assert.match(bubbleTs, /const seq = \+\+bubbleRenderSeq;/);
  assert.match(bubbleTs, /if \(seq !== bubbleRenderSeq\) return;/);
  assert.match(bubbleTs, /bubbleEl\.matches\(':hover'\)/);
  assert.match(bubbleTs, /resetHiddenState\(\)/);
  assert.match(bubbleTs, /resizeOnly/);
  assert.match(bubbleTs, /dismissOnTimeout\(\)/);
  assert.match(bubbleTs, /if \(!hoveringBubble && hovered\)/);
  const schedIdx = bubbleTs.indexOf('if (resetTimer) {');
  const awaitIdx = bubbleTs.indexOf('await presentMeasuredWindow(seq, wasHidden || resetTimer');
  assert.ok(schedIdx > 0 && awaitIdx > schedIdx, 'scheduleAutoHide must run before awaiting show_bubble_window');

  const cardTs = fs.readFileSync(path.join(ROOT, 'src/card.ts'), 'utf8');
  assert.doesNotMatch(cardTs, /setFocus\(\)/, 'card.ts must not reclaim focus asynchronously after bootstrap');
  assert.match(cardTs, /closeBtnEl\.setAttribute\('aria-label', L\.closeCard\)/);
});

test('formatSourceLabel guards against JS prototype keys', async () => {
  const fmt = await loadTsModule('src/shared/format.ts', {
    '@tauri-apps/api/core': tauriCoreMockUrl,
  });
  assert.equal(fmt.formatSourceLabel('all', 'All'), 'All');
  assert.equal(fmt.formatSourceLabel('antigravity', 'All'), 'Antigravity');
  assert.equal(fmt.formatSourceLabel('constructor', 'All'), 'constructor');
  assert.equal(fmt.formatSourceLabel('toString', 'All'), 'toString');
  assert.equal(fmt.formatSourceLabel('__proto__', 'All'), '__proto__');
});

test('formatBucketParts splits quota cleanly and preserves slash-formatted custom reset dates', async () => {
  const fmt = await loadTsModule('src/shared/format.ts', {
    '@tauri-apps/api/core': tauriCoreMockUrl,
  });
  const usdPartsEn = fmt.formatBucketParts(
    {
      id: 'cursor-cycle',
      label: 'Cursor',
      remainingPct: 16,
      usedPct: 84,
      unit: 'usd',
      usedValue: 422.31,
      limitValue: 500,
      remainingValue: 77.69,
      windowMinutes: 43200,
      resetAtMs: null,
      resetText: '1d 20h',
      status: 'warning',
      group: 'Cursor',
    },
    'en',
    'remaining',
  );
  assert.equal(usdPartsEn.pctText, '16% left');
  assert.equal(usdPartsEn.detailLeft, '$77.69 / $500');
  assert.equal(usdPartsEn.detailRight, '↻ 1d 20h');
  assert.equal(usdPartsEn.tone, 'warn');

  const usdPartsEnUsed = fmt.formatBucketParts(
    {
      id: 'cursor-cycle',
      label: 'Cursor',
      remainingPct: 16,
      usedPct: 84,
      unit: 'usd',
      usedValue: 422.31,
      limitValue: 500,
      remainingValue: 77.69,
      windowMinutes: 43200,
      resetAtMs: null,
      resetText: '1d 20h',
      status: 'warning',
      group: 'Cursor',
    },
    'en',
    'used',
  );
  assert.equal(usdPartsEnUsed.pctText, '84% used');
  assert.equal(usdPartsEnUsed.detailLeft, '$422.31 / $500');

  const usdSlashDate = fmt.formatBucketParts(
    {
      id: 'custom-usd',
      label: 'Monthly Budget',
      remainingPct: 40,
      usedPct: 60,
      unit: 'usd',
      usedValue: 420.5,
      limitValue: 700,
      remainingValue: 279.5,
      windowMinutes: 43200,
      resetAtMs: null,
      resetText: '12/31 09:00',
      status: 'warning',
      group: 'Custom',
    },
    'en',
  );
  assert.equal(usdSlashDate.detailRight, '↻ 12/31 09:00');

  const usdDuplicateReset = fmt.formatBucketParts(
    {
      id: 'dup-usd',
      label: 'Cursor',
      remainingPct: 16,
      usedPct: 84,
      unit: 'usd',
      usedValue: 422.31,
      limitValue: 500,
      remainingValue: 77.69,
      windowMinutes: 43200,
      resetAtMs: null,
      resetText: '$422.31 / $500',
      status: 'warning',
      group: 'Cursor',
    },
    'en',
  );
  assert.equal(usdDuplicateReset.detailRight, '');

  const pctSlashDate = fmt.formatBucketParts(
    {
      id: 'custom-pct',
      label: 'Weekly Quota',
      remainingPct: 72.5,
      usedPct: 27.5,
      unit: 'percent',
      usedValue: null,
      limitValue: null,
      remainingValue: null,
      windowMinutes: 10080,
      resetAtMs: null,
      resetText: '12/31 09:00',
      status: 'ok',
      group: 'Custom',
    },
    'zh-CN',
    'remaining',
  );
  assert.equal(pctSlashDate.pctText, '剩余 72.5%');
  assert.equal(pctSlashDate.detailRight, '↻ 12/31 09:00');

  const pctUsedZh = fmt.formatBucketParts(
    {
      id: 'custom-pct',
      label: 'Weekly Quota',
      remainingPct: 72.5,
      usedPct: 27.5,
      unit: 'percent',
      usedValue: null,
      limitValue: null,
      remainingValue: null,
      windowMinutes: 10080,
      resetAtMs: null,
      resetText: '12/31 09:00',
      status: 'ok',
      group: 'Custom',
    },
    'zh-CN',
    'used',
  );
  assert.equal(pctUsedZh.pctText, '已用 27.5%');

  const usdPartsZh = fmt.formatBucketParts(
    {
      id: 'cursor-cycle',
      label: 'Cursor',
      remainingPct: 16,
      usedPct: 84,
      unit: 'usd',
      usedValue: 422.31,
      limitValue: 500,
      remainingValue: 77.69,
      windowMinutes: 43200,
      resetAtMs: null,
      resetText: '1d 20h',
      status: 'warning',
      group: 'Cursor',
    },
    'zh-CN',
    'remaining',
  );
  assert.equal(usdPartsZh.pctText, '剩余 16%');

  const usdPartsZhUsed = fmt.formatBucketParts(
    {
      id: 'cursor-cycle',
      label: 'Cursor',
      remainingPct: 16,
      usedPct: 84,
      unit: 'usd',
      usedValue: 422.31,
      limitValue: 500,
      remainingValue: 77.69,
      windowMinutes: 43200,
      resetAtMs: null,
      resetText: '1d 20h',
      status: 'warning',
      group: 'Cursor',
    },
    'zh-CN',
    'used',
  );
  assert.equal(usdPartsZhUsed.pctText, '已用 84%');
});

test('accessibility: settings labels bind controls and pet is keyboard operable (#99)', () => {
  const settingsTs = fs.readFileSync(path.join(ROOT, 'src/settings.ts'), 'utf8');
  const bareLabels = settingsTs.match(/<label(?:\s+class="[^"]*")?\s*>/g) ?? [];
  assert.equal(bareLabels.length, 0, `Found <label> without for= attribute: ${bareLabels.join(', ')}`);

  const petHtml = fs.readFileSync(path.join(ROOT, 'src/pet.html'), 'utf8');
  assert.match(petHtml, /id="pet-img"[^>]*role="button"/);
  assert.match(petHtml, /id="pet-img"[^>]*tabindex="0"/);
});

test('pet enforces drag exclusivity, long-press cancel, drag preload, and fixed window size', () => {
  const petTs = fs.readFileSync(path.join(ROOT, 'src/pet.ts'), 'utf8');
  assert.match(petTs, /LONG_PRESS_CANCEL_MS = 400/);
  assert.match(petTs, /heldMs >= LONG_PRESS_CANCEL_MS/);
  assert.match(petTs, /if \(\(e\.buttons & 1\) === 0\)/);
  assert.match(petTs, /dragOrigin = null;\s*pointerDownAt = 0;\s*dragging = true;\s*userDragActive = true;/);
  assert.match(petTs, /preloadDragSprite\(\)/);
  assert.match(petTs, /packDragSpriteUrl\(\)/);
  assert.match(petTs, /applyDragSprite\(\);/);
  assert.doesNotMatch(petTs, /set_pet_bubble_bounds/);

  const cardTs = fs.readFileSync(path.join(ROOT, 'src/card.ts'), 'utf8');
  assert.match(cardTs, /blurCloseTimer/);
  assert.match(cardTs, /window\.clearTimeout\(blurCloseTimer\)/);

  const heatmapTs = fs.readFileSync(path.join(ROOT, 'src/heatmap.ts'), 'utf8');
  assert.match(heatmapTs, /function render\(\) \{\s*if \(!prefs \|\| !report\) return;\s*tooltipEl\.style\.display = 'none';/);
});

test('tauri.conf.json hardens assetProtocol, maps bundle resources, and seals macOS (#76, #79, #80, #81)', () => {
  const conf = JSON.parse(fs.readFileSync(path.join(ROOT, 'src-tauri/tauri.conf.json'), 'utf8'));
  assert.deepEqual(conf.app.security.assetProtocol.scope, []);
  assert.deepEqual(conf.app.windows, []);
  assert.match(conf.app.security.csp, /connect-src[^;]*ipc:/);
  assert.match(conf.app.security.csp, /connect-src[^;]*http:\/\/ipc\.localhost/);
  assert.match(conf.app.security.csp, /connect-src[^;]*https:\/\/ipc\.localhost/);
  assert.equal(typeof conf.bundle.resources, 'object');
  assert.equal(conf.bundle.resources['../assets/packs'], 'assets/packs');
  assert.equal(conf.bundle.resources['../LICENSE'], 'LICENSE');
  assert.equal(conf.bundle.resources['../THIRD_PARTY_NOTICES.md'], 'THIRD_PARTY_NOTICES.md');
  assert.equal(conf.bundle.macOS.signingIdentity, '-');

  const petHtml = fs.readFileSync(path.join(ROOT, 'src/pet.html'), 'utf8');
  assert.match(petHtml, /#pet-img:not\(\[src\]\)/);

  const bubbleHtml = fs.readFileSync(path.join(ROOT, 'src/bubble.html'), 'utf8');
  assert.match(bubbleHtml, /#bubble:empty\s*\{\s*display:\s*none;\s*\}/);

  const petTs = fs.readFileSync(path.join(ROOT, 'src/pet.ts'), 'utf8');
  assert.match(petTs, /invoke<boolean>\('start_pet_drag'\)/);

  const libRs = fs.readFileSync(path.join(ROOT, 'src-tauri/src/lib.rs'), 'utf8');
  const manageIdx = libRs.indexOf('app.manage(Mutex::new(state));');
  const petWinIdx = libRs.indexOf('WebviewWindowBuilder::new(handle, "pet"');
  const bubbleWinIdx = libRs.indexOf('WebviewWindowBuilder::new(handle, "bubble"');
  assert.ok(manageIdx > 0 && petWinIdx > manageIdx && bubbleWinIdx > manageIdx);
  assert.match(libRs, /hide_window_native\(&bubble\)/);
  assert.match(libRs, /position_bubble_near_pet\(&win, &bubble/);
});

test('formatBucketValue preserves slash reset dates and formatBucketParts derives tone from usedPct-only buckets', async () => {
  const fmt = await loadTsModule('src/shared/format.ts', {
    '@tauri-apps/api/core': tauriCoreMockUrl,
  });
  const slashUsd = {
    id: 'custom-usd',
    label: 'Monthly Budget',
    remainingPct: 40,
    usedPct: 60,
    unit: 'usd',
    usedValue: 420.5,
    limitValue: 700,
    remainingValue: 279.5,
    windowMinutes: 43200,
    resetAtMs: null,
    resetText: '12/31 09:00',
    status: 'warning',
    group: 'Custom',
  };
  assert.equal(
    fmt.formatBucketValue(slashUsd, 'en', 'remaining'),
    '$279.50 / $700 (40% left) · 12/31 09:00',
  );
  assert.equal(
    fmt.formatBucketValue(slashUsd, 'en', 'used'),
    '$420.50 / $700 (60% used) · 12/31 09:00',
  );

  const dupUsd = { ...slashUsd, resetText: '$279.50 / $700' };
  assert.equal(fmt.formatBucketValue(dupUsd, 'en', 'remaining'), '$279.50 / $700 (40% left)');

  const usedOnlyCrit = fmt.formatBucketParts(
    {
      id: 'used-only',
      label: 'Monthly Budget',
      remainingPct: null,
      usedPct: 90,
      unit: 'percent',
      usedValue: null,
      limitValue: null,
      remainingValue: null,
      windowMinutes: null,
      resetAtMs: null,
      resetText: null,
      status: 'ok',
      group: 'Custom',
    },
    'en',
    'used',
  );
  assert.equal(usedOnlyCrit.tone, 'crit');
  assert.equal(usedOnlyCrit.pctText, '90.0% used');

  const usedOnlyWarn = fmt.formatBucketParts(
    {
      id: 'used-only-warn',
      label: 'Monthly Budget',
      remainingPct: null,
      usedPct: 65,
      unit: 'percent',
      usedValue: null,
      limitValue: null,
      remainingValue: null,
      windowMinutes: null,
      resetAtMs: null,
      resetText: null,
      status: 'ok',
      group: 'Custom',
    },
    'en',
    'remaining',
  );
  assert.equal(usedOnlyWarn.tone, 'warn');
  assert.equal(usedOnlyWarn.pctText, '35.0% left');
});

test('turn-end delta sign matches quotaDisplayMode and prefers 5h bucket', async () => {
  const fmt = await loadTsModule('src/shared/format.ts', {
    '@tauri-apps/api/core': tauriCoreMockUrl,
  });
  assert.equal(fmt.formatTurnEndDelta(2.35, 'remaining'), '-2.4%');
  assert.equal(fmt.formatTurnEndDelta(2.35, 'used'), '+2.4%');

  const buckets = [
    { id: 'cursor-cycle', label: 'Cursor', windowMinutes: 43200 },
    { id: 'gemini-5h', label: 'Gemini 5h', windowMinutes: 300 },
  ];
  assert.equal(fmt.pickTurnEndPrimaryBucket(buckets)?.id, 'gemini-5h');
  assert.equal(fmt.pickTurnEndPrimaryBucket([buckets[0]])?.id, 'cursor-cycle');
});

test('src-tauri/icons/icon.icns contains ARGB ic04/ic05 and zero icp4/icp5/icp6 PNG chunks', () => {
  const buf = fs.readFileSync(path.join(ROOT, 'src-tauri/icons/icon.icns'));
  assert.equal(buf.subarray(0, 4).toString('ascii'), 'icns');
  assert.equal(buf.readUInt32BE(4), buf.length);

  const chunks = new Map();
  let off = 8;
  while (off < buf.length) {
    assert.ok(off + 8 <= buf.length, 'truncated icns chunk header');
    const tag = buf.subarray(off, off + 4).toString('ascii');
    const size = buf.readUInt32BE(off + 4);
    assert.ok(size >= 8 && off + size <= buf.length, `invalid icns chunk size for ${tag}`);
    chunks.set(tag, buf.subarray(off + 8, off + size));
    off += size;
  }
  assert.equal(off, buf.length);

  for (const forbidden of ['icp4', 'icp5', 'icp6']) {
    assert.equal(chunks.has(forbidden), false, `icon.icns must not contain ${forbidden}`);
  }
  for (const argbTag of ['ic04', 'ic05']) {
    const payload = chunks.get(argbTag);
    assert.ok(payload, `icon.icns missing ${argbTag}`);
    assert.equal(payload.subarray(0, 4).toString('ascii'), 'ARGB', `${argbTag} must use ARGB payload`);
  }
  for (const pngTag of ['ic07', 'ic08', 'ic09', 'ic10', 'ic11', 'ic12', 'ic13', 'ic14']) {
    const payload = chunks.get(pngTag);
    assert.ok(payload, `icon.icns missing ${pngTag}`);
    assert.deepEqual(
      [...payload.subarray(0, 8)],
      [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a],
      `${pngTag} must contain PNG payload`,
    );
  }
});

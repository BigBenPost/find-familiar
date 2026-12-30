import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import {
  applyLocaleClass,
  formatAlertPill,
  resolveImageSource,
  resolvePackAssetUrl,
} from './shared/format';
import { resolveLocale } from './shared/i18n';
import type {
  BootstrapPayload,
  BubbleCommandPayload,
  CharacterPack,
  PackChangedPayload,
  PetPrefs,
  PetVisualState,
  PokeResponse,
  SnapResponse,
  TelemetryUpdatePayload,
} from './shared/types';

type BubbleStage = 0 | 1 | 2 | 3; // 0=hidden, 1=quota, 2=dialogue, 3=turn-end

const LONG_PRESS_CANCEL_MS = 400;

const petImg = document.getElementById('pet-img') as HTMLImageElement;
const alertPill = document.getElementById('alert-pill') as HTMLSpanElement;
const alertPillText = document.getElementById('alert-pill-text') as HTMLSpanElement;

let prefs: PetPrefs | null = null;
let pack: CharacterPack | null = null;
let packRootDir: string | null = null;
let visual: PetVisualState | null = null;

let bubbleStage: BubbleStage = 0;
let dragOrigin: { x: number; y: number } | null = null;
let pointerDownAt = 0;
let dragging = false;
let userDragActive = false;
let snapTimer: number | null = null;
let preloadedDragSrc = '';

function playSound(kind: 'press' | 'release' | 'combo' | 'alert') {
  if (!prefs || !pack || prefs.soundSet === 'off' || prefs.volume <= 0) return;
  const set = pack.sounds[prefs.soundSet] ?? pack.sounds.dragon;
  const rel = set?.[kind];
  if (!rel) return;
  try {
    const audio = new Audio(resolvePackAssetUrl(pack.id, rel, packRootDir));
    audio.volume = Math.max(0, Math.min(1, prefs.volume));
    void audio.play().catch(() => {});
  } catch {
    // Ignore autoplay/device errors silently.
  }
}

function packDragSpriteUrl(): string | null {
  if (!pack) return null;
  const dragIdx = pack.states.drag;
  const idx =
    typeof dragIdx === 'number' && dragIdx >= 0 && dragIdx < pack.expressions.length
      ? dragIdx
      : Math.max(0, Math.min(pack.expressions.length - 1, visual?.expressionIndex ?? 0));
  const rel = pack.expressions[idx] ?? pack.expressions[0];
  return resolvePackAssetUrl(pack.id, rel, packRootDir);
}

function resolvedDragSpriteUrl(): string | null {
  if (!prefs || !pack) return null;
  const dragIdx = pack.states.drag;
  const idx =
    typeof dragIdx === 'number' && dragIdx >= 0 && dragIdx < pack.expressions.length
      ? dragIdx
      : Math.max(0, Math.min(pack.expressions.length - 1, visual?.expressionIndex ?? 0));
  const rel = pack.expressions[idx] ?? pack.expressions[0];
  return resolveImageSource(prefs.customFrames.drag, pack.id, rel, packRootDir);
}

function preloadDragSprite() {
  const src = resolvedDragSpriteUrl();
  if (!src || src === preloadedDragSrc) return;
  preloadedDragSrc = src;
  const img = new Image();
  img.src = src;
}

function currentPackSpriteUrl(): string | null {
  if (!pack || !visual) return null;
  const idx = Math.max(0, Math.min(pack.expressions.length - 1, visual.expressionIndex));
  const rel = pack.expressions[idx] ?? pack.expressions[0];
  return resolvePackAssetUrl(pack.id, rel, packRootDir);
}

function applyDragSprite() {
  const src = resolvedDragSpriteUrl();
  if (!src) return;
  if (petImg.dataset.currentSrc !== src) {
    petImg.dataset.currentSrc = src;
    petImg.dataset.fallbackApplied = '';
    petImg.src = src;
  }
}

function applyPrefsVisuals() {
  if (!prefs) return;
  applyLocaleClass(resolveLocale(prefs.language));
  petImg.style.width = `${prefs.size}px`;
  petImg.style.height = `${prefs.size}px`;
  petImg.style.opacity = String(prefs.opacity);
  preloadDragSprite();
  updateSprite();
}

function updateSprite() {
  if (!prefs || !pack || !visual) return;
  if (!userDragActive) {
    const idx = Math.max(0, Math.min(pack.expressions.length - 1, visual.expressionIndex));
    const rel = pack.expressions[idx] ?? pack.expressions[0];
    const customPath = prefs.customFrames[visual.customSlot];
    const src = resolveImageSource(customPath, pack.id, rel, packRootDir);
    if (petImg.dataset.currentSrc !== src) {
      petImg.dataset.currentSrc = src;
      petImg.dataset.fallbackApplied = '';
      petImg.src = src;
    }
  }

  const locale = resolveLocale(prefs.language);
  const pillText = formatAlertPill(visual, locale, prefs.quotaDisplayMode);
  if (pillText && visual.alertLevel) {
    alertPillText.textContent = pillText;
    alertPill.className = `num visible ${visual.alertLevel}`;
  } else {
    alertPillText.textContent = '';
    alertPill.className = 'num';
  }
}

// Fall back to pack drag sprite during drag, or current pack sprite otherwise.
petImg.addEventListener('error', () => {
  if (petImg.dataset.fallbackApplied === '1') return;
  const fallback = userDragActive
    ? (packDragSpriteUrl() ?? currentPackSpriteUrl())
    : currentPackSpriteUrl();
  if (fallback && petImg.src !== fallback) {
    petImg.dataset.fallbackApplied = '1';
    petImg.dataset.currentSrc = fallback;
    petImg.src = fallback;
  }
});

// Remove bounce class on completion so idle breathing animation resumes cleanly.
petImg.addEventListener('animationend', (e: AnimationEvent) => {
  if (e.animationName === 'q-bounce') {
    petImg.classList.remove('bounce');
  }
});

async function dispatchBubble(payload: BubbleCommandPayload) {
  try {
    await invoke('dispatch_bubble', { payload });
  } catch {
    // Bubble window may be unavailable during shutdown.
  }
}

async function hideBubble() {
  bubbleStage = 0;
  try {
    await invoke('hide_bubble_window');
  } catch {
    // Window may be closing.
  }
}

async function triggerPokeCycle() {
  petImg.classList.remove('bounce');
  void petImg.offsetWidth;
  petImg.classList.add('bounce');

  if (!prefs) return;
  const locale = resolveLocale(prefs.language);
  const willShowDialogue = bubbleStage === 1;
  try {
    const res = await invoke<PokeResponse>('poke_pet', {
      lang: locale,
      showDialogue: willShowDialogue,
    });
    visual = res.visualState;
    prefs.patCount = res.patCount;
    updateSprite();
    playSound(res.outcome.triggeredCombo ? 'combo' : 'release');

    if (bubbleStage === 0 || bubbleStage === 3) {
      bubbleStage = 1;
      await dispatchBubble({ kind: 'quota', resetTimer: true });
      void invoke('refresh_telemetry').catch(() => {});
    } else if (bubbleStage === 1) {
      bubbleStage = 2;
      await dispatchBubble({ kind: 'dialogue', dialogue: res.dialogue, resetTimer: true });
    } else {
      await hideBubble();
    }
  } catch {
    // Ignore transient IPC error.
  }
}

function finishDragState() {
  userDragActive = false;
  dragging = false;
  dragOrigin = null;
  pointerDownAt = 0;
  petImg.classList.remove('dragging', 'squish');
  updateSprite();
}

function scheduleDragSnapCheck(delayMs = 120) {
  if (!userDragActive) return;
  if (snapTimer !== null) window.clearTimeout(snapTimer);
  snapTimer = window.setTimeout(async () => {
    snapTimer = null;
    if (!userDragActive) return;
    try {
      const res = await invoke<SnapResponse>('snap_pet_window');
      if (res.stillDragging) {
        scheduleDragSnapCheck(120);
      } else {
        finishDragState();
      }
    } catch {
      finishDragState();
    }
  }, delayMs);
}

petImg.addEventListener('pointerdown', (e: PointerEvent) => {
  if (e.button !== 0) return;
  dragOrigin = { x: e.screenX, y: e.screenY };
  pointerDownAt = Date.now();
  dragging = false;
  petImg.classList.remove('bounce');
  petImg.classList.add('squish');
  playSound('press');
});

window.addEventListener('pointermove', (e: PointerEvent) => {
  if (userDragActive && (e.buttons & 1) === 0) {
    scheduleDragSnapCheck(30);
    return;
  }
  if (!dragOrigin || dragging) return;
  if ((e.buttons & 1) === 0) {
    dragOrigin = null;
    pointerDownAt = 0;
    petImg.classList.remove('squish');
    return;
  }
  const dx = e.screenX - dragOrigin.x;
  const dy = e.screenY - dragOrigin.y;
  if (Math.hypot(dx, dy) >= 6) {
    // Clear dragOrigin immediately because AppKit modal drag swallows pointerup.
    dragOrigin = null;
    pointerDownAt = 0;
    dragging = true;
    userDragActive = true;
    if (bubbleStage !== 0) {
      void hideBubble();
    }
    petImg.classList.remove('squish');
    applyDragSprite();
    petImg.classList.add('dragging');
    void invoke<boolean>('start_pet_drag')
      .then((started) => {
        if (started) {
          scheduleDragSnapCheck(60);
        } else {
          finishDragState();
        }
      })
      .catch(() => {
        finishDragState();
      });
  }
});

window.addEventListener('pointercancel', () => {
  dragOrigin = null;
  pointerDownAt = 0;
  petImg.classList.remove('squish');
  if (userDragActive) {
    scheduleDragSnapCheck(30);
  }
});

window.addEventListener('blur', () => {
  dragOrigin = null;
  pointerDownAt = 0;
  petImg.classList.remove('squish');
  if (userDragActive) {
    scheduleDragSnapCheck(60);
  }
});

window.addEventListener('pointerup', async (e: PointerEvent) => {
  if (e.button !== 0) return;
  if (userDragActive) {
    dragOrigin = null;
    pointerDownAt = 0;
    petImg.classList.remove('squish');
    scheduleDragSnapCheck(30);
    return;
  }
  if (!dragOrigin) return;
  const wasDragging = dragging;
  const heldMs = pointerDownAt > 0 ? Date.now() - pointerDownAt : 0;
  dragOrigin = null;
  pointerDownAt = 0;
  dragging = false;
  petImg.classList.remove('squish', 'dragging');

  if (wasDragging || heldMs >= LONG_PRESS_CANCEL_MS) return;
  await triggerPokeCycle();
});

petImg.addEventListener('keydown', (e: KeyboardEvent) => {
  if (e.key === 'Enter' || e.key === ' ') {
    e.preventDefault();
    void triggerPokeCycle();
  } else if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) {
    e.preventDefault();
    void invoke('open_card_window');
  }
});

petImg.addEventListener('contextmenu', (e: MouseEvent) => {
  e.preventDefault();
  void invoke('open_card_window');
});

async function bootstrap() {
  const data = await invoke<BootstrapPayload>('get_bootstrap');
  prefs = data.prefs;
  pack = data.pack;
  packRootDir = data.packRootDir;
  visual = data.visualState;
  applyPrefsVisuals();

  await listen<TelemetryUpdatePayload>('familiar://telemetry', async (ev) => {
    visual = ev.payload.visualState;
    updateSprite();

    if (visual.turnEndEvent && prefs?.turnCostBubble) {
      bubbleStage = 3;
      playSound('combo');
      await dispatchBubble({
        kind: 'turn-end',
        turnEndEvent: visual.turnEndEvent,
        resetTimer: true,
      });
    }
  });

  await listen<PetPrefs>('familiar://prefs-changed', (ev) => {
    prefs = ev.payload;
    applyPrefsVisuals();
  });

  await listen<PackChangedPayload>('familiar://pack-changed', (ev) => {
    pack = ev.payload.pack;
    packRootDir = ev.payload.packRootDir;
    preloadedDragSrc = '';
    petImg.dataset.currentSrc = '';
    preloadDragSprite();
    updateSprite();
  });

  await listen('familiar://show-quota-bubble', async () => {
    bubbleStage = 1;
    await dispatchBubble({ kind: 'quota', resetTimer: true });
  });

  await listen('familiar://bubble-hidden', () => {
    bubbleStage = 0;
  });

  await getCurrentWindow().onMoved(() => {
    // Only snap after an actual user-initiated drag, never on programmatic moves.
    if (userDragActive) {
      scheduleDragSnapCheck(180);
    }
  });
}

void bootstrap();

// Using the app with a game controller (Xbox layout; Windows presents most
// other controllers the same way):
//
//   D-pad or left stick   move to the nearest button, link or field that way
//   A                     press it (on a list: choose with up and down, then A)
//   B                     back: closes a question, or goes to the previous page
//   LB / RB               previous / next section of the top bar
//   right stick           scroll
//
// Only while the window is in front: a game started from Coffer gets the
// controller to itself.

import { isTauri } from './api';
import { cancelQuestion, questions } from './questions.svelte';
import { back } from './router.svelte';

const SETTING = 'coffer.controller';

export const controller = $state({
  /** The last input came from a controller: the focus and hints show. */
  active: false,
  /** A focused list (<select>) is open for choosing with up and down. */
  picking: false,
});

/** On by default in the desktop client, off in the browser. */
export function controllerEnabled(): boolean {
  const value = localStorage.getItem(SETTING);
  return value === null ? isTauri : value === 'on';
}

export function setControllerEnabled(on: boolean) {
  localStorage.setItem(SETTING, on ? 'on' : 'off');
  if (on) startController();
  else stopController();
}

// Standard gamepad layout.
const A = 0;
const B = 1;
const LB = 4;
const RB = 5;
const UP = 12;
const DOWN = 13;
const LEFT = 14;
const RIGHT = 15;

type Direction = 'up' | 'down' | 'left' | 'right';

const STICK = 0.5;
const SCROLL_DEAD_ZONE = 0.2;
const REPEAT_DELAY = 400;
const REPEAT_EVERY = 110;

/** What was held last frame, so a press acts once. */
let held = new Set<string>();
/** When each held direction repeats next. */
const repeatAt = new Map<Direction, number>();
/** The window was out of focus: ignore whatever is held when it comes back. */
let stale = true;
let frame = 0;
let lastFrame = 0;
let started = false;

function read(): { buttons: Set<string>; scroll: number } | null {
  const pads = navigator.getGamepads().filter((p): p is Gamepad => !!p?.connected);
  if (!pads.length) return null;
  const buttons = new Set<string>();
  let scroll = 0;
  for (const pad of pads) {
    pad.buttons.forEach((b, i) => {
      if (b.pressed) buttons.add(String(i));
    });
    const [lx = 0, ly = 0, , ry = 0] = pad.axes;
    if (ly < -STICK) buttons.add('up');
    if (ly > STICK) buttons.add('down');
    if (lx < -STICK) buttons.add('left');
    if (lx > STICK) buttons.add('right');
    if (Math.abs(ry) > Math.abs(scroll)) scroll = ry;
  }
  for (const [button, direction] of [
    [UP, 'up'],
    [DOWN, 'down'],
    [LEFT, 'left'],
    [RIGHT, 'right'],
  ] as const) {
    if (buttons.has(String(button))) buttons.add(direction);
  }
  return { buttons, scroll };
}

function poll(now: number) {
  frame = requestAnimationFrame(poll);
  const elapsed = Math.min(now - lastFrame, 100);
  lastFrame = now;
  const state = document.hasFocus() ? read() : null;
  if (!state) {
    stale = true;
    return;
  }
  const { buttons, scroll } = state;
  if (stale) {
    // What is held now repeats only once let go and pressed again.
    stale = false;
    held = buttons;
    repeatAt.clear();
    return;
  }
  const pressed = (b: string) => buttons.has(b) && !held.has(b);
  for (const direction of ['up', 'down', 'left', 'right'] as const) {
    if (!buttons.has(direction)) {
      repeatAt.delete(direction);
    } else if (pressed(direction)) {
      repeatAt.set(direction, now + REPEAT_DELAY);
      input(() => onDirection(direction));
    } else if (now >= (repeatAt.get(direction) ?? Infinity)) {
      repeatAt.set(direction, now + REPEAT_EVERY);
      input(() => onDirection(direction));
    }
  }
  if (pressed(String(A))) input(onA);
  if (pressed(String(B))) input(onB);
  if (pressed(String(LB))) input(() => section(-1));
  if (pressed(String(RB))) input(() => section(1));
  if (Math.abs(scroll) > SCROLL_DEAD_ZONE) {
    input(() => {
      const speed = (Math.abs(scroll) - SCROLL_DEAD_ZONE) / (1 - SCROLL_DEAD_ZONE);
      window.scrollBy(0, Math.sign(scroll) * speed * speed * 1.2 * elapsed);
    });
  }
  held = buttons;
}

function input(action: () => void) {
  if (!controller.active) {
    controller.active = true;
    document.documentElement.classList.add('controller');
  }
  action();
}

/** Mouse or keyboard again: hide the controller's focus and hints. */
function leave() {
  // The focus is the mouse's or keyboard's now: a page still loading doesn't take it.
  clearInterval(settle);
  if (!controller.active) return;
  controller.active = false;
  setPicking(false);
  document.documentElement.classList.remove('controller');
}

let mouseX = -1;
let mouseY = -1;

// Browsers send a mousemove when the page scrolls under a still mouse;
// only a real move counts.
function onMouseMove(e: MouseEvent) {
  // The first one only tells where the mouse is.
  const moved = mouseX >= 0 && Math.abs(e.screenX - mouseX) + Math.abs(e.screenY - mouseY) > 3;
  mouseX = e.screenX;
  mouseY = e.screenY;
  if (moved) leave();
}

function loop() {
  if (!frame && navigator.getGamepads().some((p) => p?.connected)) {
    stale = true;
    frame = requestAnimationFrame(poll);
  }
}

function onDisconnected() {
  if (navigator.getGamepads().some((p) => p?.connected)) return;
  cancelAnimationFrame(frame);
  frame = 0;
  leave();
}

/** Follows controllers if the setting is on. Safe to call repeatedly. */
export function startController() {
  if (started || !controllerEnabled() || !('getGamepads' in navigator)) return;
  started = true;
  // Browsers show a controller to the page once one of its buttons is pressed.
  window.addEventListener('gamepadconnected', loop);
  window.addEventListener('gamepaddisconnected', onDisconnected);
  window.addEventListener('mousemove', onMouseMove, true);
  window.addEventListener('mousedown', leave, true);
  window.addEventListener('keydown', leave, true);
  window.addEventListener('wheel', leave, { capture: true, passive: true });
  document.addEventListener('focusout', onFocusOut);
  loop();
}

export function stopController() {
  if (!started) return;
  started = false;
  cancelAnimationFrame(frame);
  frame = 0;
  window.removeEventListener('gamepadconnected', loop);
  window.removeEventListener('gamepaddisconnected', onDisconnected);
  window.removeEventListener('mousemove', onMouseMove, true);
  window.removeEventListener('mousedown', leave, true);
  window.removeEventListener('keydown', leave, true);
  window.removeEventListener('wheel', leave, true);
  document.removeEventListener('focusout', onFocusOut);
  leave();
}

// Also fires while Svelte removes the focused element, where state can't change.
function onFocusOut() {
  if (controller.picking) queueMicrotask(() => setPicking(false));
}

function setPicking(on: boolean) {
  if (controller.picking === on) return;
  controller.picking = on;
  document.documentElement.classList.toggle('picking', on);
}

// ---- Moving the focus -------------------------------------------------------

const FOCUSABLE =
  'a[href], button, input:not([type="hidden"]), select, textarea, summary, [tabindex]:not([tabindex="-1"])';

/** Where the focus can go: inside an open dialog, or the whole page. */
function targets(): HTMLElement[] {
  const dialogs = document.querySelectorAll('dialog[open]');
  const root: ParentNode = dialogs[dialogs.length - 1] ?? document;
  return [...root.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((el) => {
    if ((el as HTMLButtonElement).disabled || el.closest('[inert]')) return false;
    const rect = el.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0 && getComputedStyle(el).visibility !== 'hidden';
  });
}

function isTextField(el: Element): boolean {
  if (el instanceof HTMLTextAreaElement) return true;
  return el instanceof HTMLInputElement && ['text', 'search', 'url', 'password', 'email', 'number'].includes(el.type);
}

function focus(el: HTMLElement) {
  el.focus({ preventScroll: true });
  el.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'smooth' });
}

function inView(el: HTMLElement): boolean {
  const r = el.getBoundingClientRect();
  return r.bottom > 0 && r.top < window.innerHeight;
}

/** The default focus of a page: its main action if it marks one, else the first thing in view. */
function focusDefault(): boolean {
  const all = targets();
  const marked = all.find((el) => el.matches('[data-controller-default]'));
  const main = all.filter((el) => el.closest('main'));
  const target = marked ?? main.find(inView) ?? all.find(inView) ?? all[0];
  if (target) focus(target);
  return !!target;
}

/** How far `to` is from `from` going `direction`; Infinity if it isn't that way. */
function distance(from: DOMRect, to: DOMRect, direction: Direction): number {
  const gap = (a0: number, a1: number, b0: number, b1: number) => Math.max(0, b0 - a1, a0 - b1);
  const fx = from.left + from.width / 2;
  const fy = from.top + from.height / 2;
  const tx = to.left + to.width / 2;
  const ty = to.top + to.height / 2;
  let along: number;
  let across: number;
  switch (direction) {
    case 'down':
      if (ty <= fy + 1 || to.bottom <= from.bottom) return Infinity;
      along = to.top - from.bottom;
      across = gap(from.left, from.right, to.left, to.right);
      break;
    case 'up':
      if (ty >= fy - 1 || to.top >= from.top) return Infinity;
      along = from.top - to.bottom;
      across = gap(from.left, from.right, to.left, to.right);
      break;
    case 'right':
      if (tx <= fx + 1 || to.right <= from.right) return Infinity;
      along = to.left - from.right;
      across = gap(from.top, from.bottom, to.top, to.bottom);
      break;
    case 'left':
      if (tx >= fx - 1 || to.left >= from.left) return Infinity;
      along = from.left - to.right;
      across = gap(from.top, from.bottom, to.top, to.bottom);
      break;
  }
  // Prefer what lines up; among equals, what is closest.
  return Math.max(along, 0) + across * 3 + Math.hypot(tx - fx, ty - fy) * 0.1;
}

function onDirection(direction: Direction) {
  const current = document.activeElement;
  if (controller.picking && current instanceof HTMLSelectElement) {
    if (direction === 'up' || direction === 'down') pick(current, direction === 'up' ? -1 : 1);
    return;
  }
  const all = targets();
  if (!(current instanceof HTMLElement) || !all.includes(current)) {
    focusDefault();
    return;
  }
  const from = current.getBoundingClientRect();
  const nearest = (among: HTMLElement[]) => {
    let best: HTMLElement | null = null;
    let bestDistance = Infinity;
    for (const el of among) {
      if (el === current) continue;
      const d = distance(from, el.getBoundingClientRect(), direction);
      if (d < bestDistance) {
        best = el;
        bestDistance = d;
      }
    }
    return best;
  };
  // Within the page first: the top bar is always on screen, and is often
  // nearer than the controls at the top of the page.
  const main = current.closest('main');
  const best = (main && nearest(all.filter((el) => main.contains(el)))) || nearest(all);
  const vertical = direction === 'up' || direction === 'down';
  if (vertical && !inDialog(current)) {
    // Long text with nothing to press in it (the docs): scroll through it
    // instead of jumping far past it.
    const sign = direction === 'down' ? 1 : -1;
    const r = best?.getBoundingClientRect();
    const far = r
      ? sign > 0
        ? r.top > window.innerHeight * 1.5
        : r.bottom < -window.innerHeight * 0.5
      : true;
    if (far) {
      window.scrollBy({ top: sign * window.innerHeight * 0.6, behavior: 'smooth' });
      return;
    }
  }
  if (best) focus(best);
}

function inDialog(el: Element): boolean {
  return !!el.closest('dialog');
}

/** Moves the choice of a list one up or down, as if picked by hand. */
function pick(select: HTMLSelectElement, step: number) {
  let i = select.selectedIndex;
  do i += step;
  while (i >= 0 && i < select.options.length && select.options[i]!.disabled);
  if (i < 0 || i >= select.options.length) return;
  select.selectedIndex = i;
  select.dispatchEvent(new Event('input', { bubbles: true }));
  select.dispatchEvent(new Event('change', { bubbles: true }));
}

function onA() {
  const el = document.activeElement;
  if (!(el instanceof HTMLElement) || !targets().includes(el)) {
    focusDefault();
    return;
  }
  if (el instanceof HTMLSelectElement) {
    setPicking(!controller.picking);
    return;
  }
  // Typing needs a keyboard; the field already has the focus for it.
  if (isTextField(el)) return;
  // An answer to a question isn't a spot on the page to come back to.
  if (!inDialog(el)) remember(el);
  el.click();
}

function onB() {
  if (controller.picking) {
    setPicking(false);
    return;
  }
  if (questions.open.length) {
    cancelQuestion();
    return;
  }
  if (document.querySelector('dialog[open]')) return;
  back();
}

/** LB and RB: the previous or next section of the top bar. */
function section(step: number) {
  if (document.querySelector('dialog[open]')) return;
  const links = [...document.querySelectorAll<HTMLAnchorElement>('header nav a')];
  if (!links.length) return;
  const current = links.findIndex((a) => a.classList.contains('active'));
  const next = current < 0 ? (step > 0 ? 0 : links.length - 1) : (current + step + links.length) % links.length;
  links[next]!.click();
}

// ---- The focus across pages -------------------------------------------------

/** The page's address → what had the focus when A was last pressed there. */
const memory = new Map<string, { href: string | null; index: number }>();
let page = '';
let settle = 0;

function remember(el: HTMLElement) {
  memory.set(page, { href: el instanceof HTMLAnchorElement ? el.getAttribute('href') : null, index: targets().indexOf(el) });
}

function remembered(): HTMLElement | null {
  const spot = memory.get(page);
  if (!spot) return null;
  const all = targets();
  if (spot.href !== null) return all.find((el) => el instanceof HTMLAnchorElement && el.getAttribute('href') === spot.href) ?? null;
  return all[spot.index] ?? null;
}

/**
 * Called when the page changes. With a controller in use, puts the focus
 * back where it was on this page (coming back to the library, say), or on
 * the page's main action, once the page has loaded.
 */
export function pageChanged(address: string) {
  page = address;
  clearInterval(settle);
  if (!controller.active) return;
  // Wait longer for a remembered spot: a list may still be loading.
  const until = performance.now() + (memory.has(page) ? 2000 : 600);
  settle = window.setInterval(() => {
    const done = performance.now() > until;
    const focused = document.activeElement;
    if (focused instanceof HTMLElement && focused !== document.body && targets().includes(focused)) {
      clearInterval(settle);
      return;
    }
    const target =
      remembered() ?? targets().find((el) => el.closest('main') && el.matches('[data-controller-default]'));
    if (target) {
      clearInterval(settle);
      focus(target);
    } else if (done) {
      clearInterval(settle);
      focusDefault();
    }
  }, 100);
}

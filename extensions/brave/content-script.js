(() => {
  const MESSAGE_TYPE = 'aw-limiter:restriction';
  const INSTANCE_KEY = '__awLimiterRestrictionOverlay';
  const EVENTS_TO_BLOCK = [
    'beforeinput', 'click', 'contextmenu', 'copy', 'cut', 'input', 'keydown',
    'keypress', 'keyup', 'mousedown', 'paste', 'pointerdown', 'submit', 'touchmove', 'wheel',
  ];

  if (globalThis[INSTANCE_KEY]) return;
  globalThis[INSTANCE_KEY] = true;

  let overlay;
  let blocked = false;
  let previousFocus;
  let pendingHostname = '';

  function isBrowserNavigationShortcut(event) {
    const key = event.key.toLowerCase();
    return (event.altKey && ['arrowleft', 'arrowright'].includes(key))
      || ((event.ctrlKey || event.metaKey) && ['l', 'r', 't', 'w'].includes(key))
      || event.key === 'F5';
  }

  function insideOverlay(target) {
    return target === overlay || overlay?.contains(target);
  }

  function keepPageBlocked(event) {
    if (!overlay || (event.type === 'keydown' && isBrowserNavigationShortcut(event))) return;
    event.preventDefault();
    event.stopImmediatePropagation();
  }

  function keepFocusInOverlay(event) {
    if (!overlay || insideOverlay(event.target)) return;
    event.stopImmediatePropagation();
    overlay.focus({preventScroll: true});
  }

  function removeOverlay() {
    blocked = false;
    if (!overlay) {
      previousFocus = undefined;
      return;
    }
    for (const type of EVENTS_TO_BLOCK) document.removeEventListener(type, keepPageBlocked, true);
    document.removeEventListener('focusin', keepFocusInOverlay, true);
    overlay.remove();
    overlay = undefined;

    if (previousFocus?.isConnected && typeof previousFocus.focus === 'function') {
      previousFocus.focus({preventScroll: true});
    }
    previousFocus = undefined;
  }

  function mountOverlay() {
    if (!blocked) return;
    if (overlay?.isConnected) {
      const site = overlay.shadowRoot?.querySelector('[data-site]');
      if (site) site.textContent = pendingHostname;
      return;
    }

    if (!document.documentElement) {
      document.addEventListener('DOMContentLoaded', mountOverlay, {once: true});
      return;
    }

    overlay = document.createElement('div');
    overlay.tabIndex = -1;
    overlay.setAttribute('role', 'alertdialog');
    overlay.setAttribute('aria-modal', 'true');
    overlay.setAttribute('aria-label', 'Website paused by aw-limiter');
    overlay.style.setProperty('all', 'initial', 'important');
    overlay.style.setProperty('position', 'fixed', 'important');
    overlay.style.setProperty('inset', '0', 'important');
    overlay.style.setProperty('z-index', '2147483647', 'important');
    overlay.style.setProperty('display', 'block', 'important');

    const shadow = overlay.attachShadow({mode: 'open'});
    const style = document.createElement('style');
    style.textContent = `
      :host { all: initial; position: fixed; inset: 0; z-index: 2147483647; display: block; }
      .backdrop { display: grid; place-items: center; min-height: 100vh; padding: 24px; background: #121214; color: #f5f5f7; font: 16px/1.5 Inter, ui-sans-serif, system-ui, sans-serif; }
      main { box-sizing: border-box; width: min(100%, 480px); padding: 36px; border: 1px solid #2c2c34; border-radius: 16px; background: #1c1c21; text-align: center; }
      .mark { display: grid; place-items: center; width: 48px; height: 48px; margin: 0 auto 22px; border-radius: 15px; background: #8b7cf6; color: #171224; font-size: 28px; font-weight: 750; }
      .eyebrow { margin: 0; color: #a69afa; font-size: 12px; letter-spacing: .14em; text-transform: uppercase; }
      h1 { margin: 8px 0 12px; font-size: clamp(30px, 7vw, 42px); letter-spacing: -.04em; line-height: 1.15; }
      [data-site] { margin: 0; color: #f5f5f7; font-weight: 600; overflow-wrap: anywhere; }
      .message { margin: 14px 0 0; color: #a09eaa; }
      .preserve { margin: 18px 0 0; color: #777682; font-size: 14px; }
      @media (max-width: 480px) { main { padding: 28px 22px; } }
    `;

    const backdrop = document.createElement('div');
    backdrop.className = 'backdrop';
    const main = document.createElement('main');
    const mark = document.createElement('div');
    mark.className = 'mark';
    mark.setAttribute('aria-hidden', 'true');
    mark.textContent = 'a';
    const eyebrow = document.createElement('p');
    eyebrow.className = 'eyebrow';
    eyebrow.textContent = 'aw-limiter';
    const heading = document.createElement('h1');
    heading.textContent = 'This site is paused';
    const site = document.createElement('p');
    site.setAttribute('data-site', '');
    site.textContent = pendingHostname;
    const message = document.createElement('p');
    message.className = 'message';
    message.textContent = 'It is restricted by your current focus or daily website limit.';
    const preserve = document.createElement('p');
    preserve.className = 'preserve';
    preserve.textContent = 'This page stays open, so your in-progress work is still here when the restriction ends.';

    main.append(mark, eyebrow, heading, site, message, preserve);
    backdrop.append(main);
    shadow.append(style, backdrop);
    document.documentElement.append(overlay);

    for (const type of EVENTS_TO_BLOCK) document.addEventListener(type, keepPageBlocked, true);
    document.addEventListener('focusin', keepFocusInOverlay, true);
    overlay.focus({preventScroll: true});
  }

  chrome.runtime.onMessage.addListener((message) => {
    if (message?.type !== MESSAGE_TYPE || typeof message.blocked !== 'boolean') return;
    if (!message.blocked) {
      removeOverlay();
      return;
    }

    blocked = true;
    pendingHostname = typeof message.hostname === 'string' ? message.hostname : '';
    if (!overlay) previousFocus = document.activeElement;
    mountOverlay();
  });
})();

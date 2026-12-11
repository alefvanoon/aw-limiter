import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import test from 'node:test';
import vm from 'node:vm';

const source = await readFile(new URL('./content-script.js', import.meta.url), 'utf8');

class FakeElement {
  constructor(document, tagName) {
    this.document = document;
    this.tagName = tagName;
    this.children = [];
    this.attributes = new Map();
    this.parentNode = undefined;
    this.textContent = '';
    this.className = '';
    this.tabIndex = 0;
    this.style = {setProperty() {}};
  }

  get isConnected() {
    return this === this.document.documentElement || Boolean(this.parentNode?.isConnected);
  }

  append(...children) {
    for (const child of children) {
      child.parentNode = this;
      this.children.push(child);
    }
  }

  appendChild(child) {
    this.append(child);
    return child;
  }

  attachShadow() {
    this.shadowRoot = new FakeElement(this.document, 'shadow-root');
    this.shadowRoot.parentNode = this;
    return this.shadowRoot;
  }

  setAttribute(name, value) {
    this.attributes.set(name, value);
  }

  contains(target) {
    return this.children.some((child) => child === target || child.contains(target));
  }

  querySelector(selector) {
    const attribute = selector.slice(1, -1);
    for (const child of this.children) {
      if (child.attributes.has(attribute)) return child;
      const nested = child.querySelector(selector);
      if (nested) return nested;
    }
    return null;
  }

  focus() {
    this.document.activeElement = this;
  }

  remove() {
    if (!this.parentNode) return;
    this.parentNode.children = this.parentNode.children.filter((child) => child !== this);
    this.parentNode = undefined;
  }
}

function loadContentScript() {
  const listeners = new Map();
  const document = {
    activeElement: undefined,
    documentElement: undefined,
    createElement(tagName) {
      return new FakeElement(document, tagName);
    },
    addEventListener(type, listener) {
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type).add(listener);
    },
    removeEventListener(type, listener) {
      listeners.get(type)?.delete(listener);
    },
  };
  document.documentElement = new FakeElement(document, 'html');
  const chrome = {runtime: {onMessage: {addListener(listener) { listeners.set('message', listener); }}}};
  const context = vm.createContext({chrome, document});
  vm.runInContext(source, context);
  const onMessage = listeners.get('message');
  return {document, listeners, onMessage};
}

test('covers an open page without replacing it and restores focus on unblock', () => {
  const {document, listeners, onMessage} = loadContentScript();
  let restored = false;
  const previousFocus = {
    isConnected: true,
    focus() {
      restored = true;
      document.activeElement = this;
    },
  };
  document.activeElement = previousFocus;

  onMessage({type: 'aw-limiter:restriction', blocked: true, hostname: 'example.org'});

  assert.equal(document.documentElement.children.length, 1);
  const overlay = document.documentElement.children[0];
  assert.equal(overlay.attributes.get('role'), 'alertdialog');
  assert.equal(document.activeElement, overlay);
  assert.equal(overlay.shadowRoot.querySelector('[data-site]').textContent, 'example.org');
  assert.ok(listeners.has('keydown'));

  onMessage({type: 'aw-limiter:restriction', blocked: false, hostname: 'example.org'});

  assert.equal(document.documentElement.children.length, 0);
  assert.equal(document.activeElement, previousFocus);
  assert.equal(restored, true);
  assert.equal(listeners.get('keydown').size, 0);
});

test('updates the visible hostname safely while a restriction stays active', () => {
  const {document, onMessage} = loadContentScript();
  onMessage({type: 'aw-limiter:restriction', blocked: true, hostname: 'example.org'});
  onMessage({type: 'aw-limiter:restriction', blocked: true, hostname: '<img onerror=alert(1)>'});

  const overlay = document.documentElement.children[0];
  assert.equal(overlay.shadowRoot.querySelector('[data-site]').textContent, '<img onerror=alert(1)>');
  assert.equal(overlay.shadowRoot.querySelector('[data-site]').children.length, 0);
});

test('does not mount a delayed block after it was removed before DOMContentLoaded', () => {
  const {document, listeners, onMessage} = loadContentScript();
  document.documentElement = undefined;
  onMessage({type: 'aw-limiter:restriction', blocked: true, hostname: 'example.org'});
  onMessage({type: 'aw-limiter:restriction', blocked: false, hostname: 'example.org'});
  document.documentElement = new FakeElement(document, 'html');
  listeners.get('DOMContentLoaded').values().next().value();

  assert.equal(document.documentElement.children.length, 0);
});

test('blocks page keyboard input but leaves browser navigation shortcuts available', () => {
  const {document, listeners, onMessage} = loadContentScript();
  onMessage({type: 'aw-limiter:restriction', blocked: true, hostname: 'example.org'});
  const keydown = [...listeners.get('keydown')][0];
  const event = (key, options = {}) => ({
    type: 'keydown', key, target: {}, ...options,
    preventDefault() { this.defaultPrevented = true; },
    stopImmediatePropagation() { this.stopped = true; },
  });

  const pageInput = event('a');
  keydown(pageInput);
  assert.equal(pageInput.defaultPrevented, true);
  assert.equal(pageInput.stopped, true);

  const addressBar = event('l', {ctrlKey: true});
  keydown(addressBar);
  assert.equal(addressBar.defaultPrevented, undefined);
  assert.equal(addressBar.stopped, undefined);
});

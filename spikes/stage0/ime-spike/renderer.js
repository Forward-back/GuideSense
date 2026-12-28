const state = { interactive: false, composing: false, hoverInteractive: false };

const btn = document.getElementById('btn');
const statusEl = document.getElementById('status');
const editor = document.getElementById('editor');
const input = document.getElementById('ime-input');
const composingEl = document.getElementById('composing');
const draftEl = document.getElementById('draft');
const annotations = document.getElementById('annotations');

function log(line) {
  if (window.gs && window.gs.log) {
    window.gs.log(line);
  }
}

function setHoverInteractive(over) {
  if (state.interactive) {
    return;
  }
  if (over !== state.hoverInteractive) {
    state.hoverInteractive = over;
    window.gs.setPassThrough(!over);
    log(`HOVER interactive=${over} pass_through=${!over}`);
  }
}

function isOverUi(e) {
  const el = document.elementFromPoint(e.clientX, e.clientY);
  return !!(el && el.closest('#panel, #editor'));
}

window.addEventListener('mousemove', (e) => {
  if (state.interactive) {
    return;
  }
  setHoverInteractive(isOverUi(e));
});
window.addEventListener('mouseleave', () => setHoverInteractive(false));

function enterInputMode(reason) {
  if (state.interactive) {
    return;
  }
  state.interactive = true;
  editor.style.display = 'block';
  input.value = '';
  draftEl.textContent = '';
  composingEl.textContent = 'false';
  state.composing = false;
  window.gs.enterInput();
  setTimeout(() => input.focus(), 10);
  statusEl.textContent = '输入态（穿透关闭；Enter 确认 / Esc 取消）';
  log(`ENTER_INPUT reason=${reason}`);
}

function exitInputMode(cancelled) {
  if (!state.interactive) {
    return;
  }
  state.interactive = false;
  state.hoverInteractive = false;
  editor.style.display = 'none';
  window.gs.exitInput();
  statusEl.textContent = '穿透中（点击按钮进入输入态）';
  log(`EXIT_INPUT cancelled=${cancelled}`);
}

function commit() {
  const text = input.value.trim();
  if (text) {
    const span = document.createElement('span');
    span.textContent = text;
    annotations.appendChild(span);
    log(`COMMIT text=${JSON.stringify(text)}`);
  }
  exitInputMode(false);
}

btn.addEventListener('click', (e) => {
  e.stopPropagation();
  if (!state.interactive) {
    enterInputMode('button');
  }
});

input.addEventListener('compositionstart', () => {
  state.composing = true;
  composingEl.textContent = 'true';
  log('COMPOSITION_START');
});
input.addEventListener('compositionupdate', (e) => {
  draftEl.textContent = e.data || '';
});
input.addEventListener('compositionend', (e) => {
  state.composing = false;
  composingEl.textContent = 'false';
  draftEl.textContent = e.data || '';
  log(`COMPOSITION_END data=${JSON.stringify(e.data || '')}`);
});
input.addEventListener('input', () => {
  if (!state.composing) {
    draftEl.textContent = input.value;
  }
});
input.addEventListener('keydown', (e) => {
  if (e.key === 'Enter' && !e.isComposing && !state.composing) {
    e.preventDefault();
    commit();
  } else if (e.key === 'Escape') {
    e.preventDefault();
    input.value = '';
    exitInputMode(true);
  }
});

// Hooks used only by main.js --self-test.
window.__gs = {
  enterInputMode,
  exitInputMode,
  commit,
  setInputValue: (v) => {
    input.value = v;
    draftEl.textContent = v;
  },
  getState: () => ({
    ...state,
    value: input.value,
    annotations: Array.from(annotations.children).map((c) => c.textContent),
    editorDisplay: editor.style.display,
    activeElement: document.activeElement ? document.activeElement.id : null,
  }),
};

log('RENDERER_READY');

(function () {
  'use strict';
  const data = window.__REPORT__ || {};
  const L = data.i18n || {};
  const storagePrefix = 'schematic-review:';
  const cards = Array.from(document.querySelectorAll('.finding'));
  const groups = Array.from(document.querySelectorAll('.group'));
  const state = { severity: 'all', category: 'all', page: 'all', status: 'all', q: '', shots: false };
  let storageOK = true;

  function $(sel, root) { return (root || document).querySelector(sel); }
  function $all(sel, root) { return Array.from((root || document).querySelectorAll(sel)); }
  function toast(msg) {
    const el = $('#toast');
    if (!el) return;
    el.textContent = msg;
    el.classList.add('show');
    clearTimeout(toast._t);
    toast._t = setTimeout(() => el.classList.remove('show'), 1800);
  }
  function storageGet(key) {
    if (!storageOK) return null;
    try { return localStorage.getItem(key); } catch { storageOK = false; return null; }
  }
  function storageSet(key, val) {
    if (!storageOK) return false;
    try { localStorage.setItem(key, val); return true; } catch { storageOK = false; return false; }
  }

  // ---------- Filters ----------
  function applyFilters() {
    let shown = 0;
    for (const card of cards) {
      const ok = (state.severity === 'all' || card.dataset.severity === state.severity) &&
        (state.category === 'all' || card.dataset.category === state.category) &&
        (state.page === 'all' || card.dataset.page === state.page) &&
        (state.status === 'all' || (card._review && card._review.status) === state.status) &&
        (!state.shots || card.dataset.shot === '1') &&
        (!state.q || (card.dataset.search || '').includes(state.q));
      card.hidden = !ok;
      if (ok) shown++;
    }
    for (const group of groups) {
      const visible = $all('.finding:not([hidden])', group).length;
      group.hidden = visible === 0;
      const count = $('.group-count', group);
      if (count) count.textContent = String(visible);
    }
    const counter = $('#visible-count');
    if (counter) counter.textContent = String(shown);
    const empty = $('#filter-empty');
    if (empty) empty.hidden = shown !== 0 || cards.length === 0;
    for (const row of $all('.matrix tbody tr[data-filter-value]')) {
      const active = (row.dataset.filterType === 'category' && state.category === row.dataset.filterValue) ||
        (row.dataset.filterType === 'page' && state.page === row.dataset.filterValue);
      row.setAttribute('aria-selected', active ? 'true' : 'false');
    }
  }
  function setSeverity(sev) {
    state.severity = sev;
    for (const pill of $all('.sev-pill')) pill.setAttribute('aria-pressed', pill.dataset.severity === sev ? 'true' : 'false');
    applyFilters();
  }
  for (const pill of $all('.sev-pill')) {
    pill.addEventListener('click', () => setSeverity(pill.dataset.severity || 'all'));
  }
  const catSel = $('#filter-category');
  if (catSel) catSel.addEventListener('change', () => { state.category = catSel.value; applyFilters(); });
  const pageSel = $('#filter-page');
  if (pageSel) pageSel.addEventListener('change', () => { state.page = pageSel.value; applyFilters(); });
  const statusSel = $('#filter-status');
  if (statusSel) statusSel.addEventListener('change', () => { state.status = statusSel.value; applyFilters(); });
  const shotsChip = $('#only-shots');
  if (shotsChip) shotsChip.addEventListener('click', () => {
    state.shots = !state.shots;
    shotsChip.setAttribute('aria-pressed', state.shots ? 'true' : 'false');
    applyFilters();
  });
  const search = $('#search');
  if (search) search.addEventListener('input', () => { state.q = search.value.trim().toLowerCase(); applyFilters(); });
  const clearBtn = $('#clear-filters');
  if (clearBtn) clearBtn.addEventListener('click', () => {
    state.category = 'all'; state.page = 'all'; state.status = 'all'; state.q = ''; state.shots = false;
    if (catSel) catSel.value = 'all';
    if (pageSel) pageSel.value = 'all';
    if (statusSel) statusSel.value = 'all';
    if (search) search.value = '';
    if (shotsChip) shotsChip.setAttribute('aria-pressed', 'false');
    setSeverity('all');
  });
  for (const row of $all('.matrix tbody tr[data-filter-value]')) {
    const activate = () => {
      const type = row.dataset.filterType;
      const value = row.dataset.filterValue;
      const sel = type === 'category' ? catSel : pageSel;
      const key = type === 'category' ? 'category' : 'page';
      state[key] = state[key] === value ? 'all' : value;
      if (sel) sel.value = state[key];
      applyFilters();
    };
    row.addEventListener('click', activate);
    row.addEventListener('keydown', (e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); activate(); } });
  }

  // ---------- Compact rows ----------
  function setExpanded(card, expanded) {
    card.classList.toggle('compact', !expanded);
    const btn = $('.finding-toggle', card);
    if (btn) btn.setAttribute('aria-expanded', expanded ? 'true' : 'false');
  }
  for (const card of cards) {
    const head = $('.finding-head', card);
    if (!head || !card.classList.contains('compact')) continue;
    head.addEventListener('click', () => setExpanded(card, card.classList.contains('compact')));
  }
  for (const btn of $all('.group-action-btn')) {
    btn.addEventListener('click', () => {
      const group = btn.closest('.group');
      const expand = btn.dataset.action === 'expand';
      for (const card of $all('.finding.compact', group)) setExpanded(card, expand);
    });
  }
  const toggleAll = $('#toggle-all');
  if (toggleAll) toggleAll.addEventListener('click', () => {
    const expand = toggleAll.dataset.state !== 'expanded';
    for (const card of cards) if (card.classList.contains('compact')) setExpanded(card, expand);
    toggleAll.dataset.state = expand ? 'expanded' : 'collapsed';
    toggleAll.textContent = expand ? (L.collapseAll || 'Collapse all') : (L.expandAll || 'Expand all');
  });

  // ---------- Review marks ----------
  function loadState(key) {
    const raw = storageGet(storagePrefix + key);
    if (!raw) return { status: 'pending', note: '' };
    try { return Object.assign({ status: 'pending', note: '' }, JSON.parse(raw)); } catch { return { status: 'pending', note: '' }; }
  }
  function updateProgress() {
    let done = 0;
    for (const card of cards) {
      const s = card._review ? card._review.status : 'pending';
      if (s === 'confirmed' || s === 'waived') done++;
    }
    const text = $('#progress-text');
    if (text) text.textContent = (L.progress || '{done} / {total}').replace('{done}', String(done)).replace('{total}', String(cards.length));
    const fill = $('#progress-fill');
    if (fill) fill.style.width = cards.length ? `${Math.round((done / cards.length) * 100)}%` : '0%';
  }
  for (const card of cards) {
    const key = card.dataset.findingKey;
    if (!key) continue;
    const saved = loadState(key);
    card._review = saved;
    const buttons = $all('.review-state-btn', card);
    const note = $('.review-note', card);
    const pill = $('.status-pill', card);
    if (note) note.value = saved.note || '';
    const sync = () => {
      for (const b of buttons) b.setAttribute('aria-pressed', b.dataset.status === saved.status ? 'true' : 'false');
      if (pill) {
        pill.dataset.status = saved.status;
        const labels = { pending: L.statusPending, confirmed: L.statusConfirmed, waived: L.statusWaived };
        pill.textContent = labels[saved.status] || saved.status;
      }
      card.dataset.status = saved.status;
    };
    sync();
    const persist = () => {
      saved.updatedAt = new Date().toISOString();
      if (!storageSet(storagePrefix + key, JSON.stringify(saved))) toast(L.storageFailed || 'localStorage unavailable');
      sync();
      updateProgress();
      if (state.status !== 'all') applyFilters();
    };
    for (const b of buttons) {
      b.addEventListener('click', () => { saved.status = b.dataset.status; persist(); });
    }
    if (note) note.addEventListener('change', () => { saved.note = note.value; persist(); });
  }
  updateProgress();

  // ---------- Lightbox ----------
  const lightbox = $('#lightbox');
  const lightboxImg = $('#lightbox-img');
  let zoom = 1;
  function setZoom(z) {
    zoom = Math.min(4, Math.max(1, z));
    if (lightboxImg) lightboxImg.style.transform = `scale(${zoom})`;
  }
  function closeLightbox() { if (lightbox) { lightbox.hidden = true; setZoom(1); } }

  // ---------- Delegated clicks ----------
  document.addEventListener('click', (e) => {
    const img = e.target.closest('.shot img');
    if (img && lightbox && lightboxImg) {
      lightboxImg.src = img.src;
      lightbox.hidden = false;
      setZoom(1);
      return;
    }
    if (e.target.closest('.lightbox-close') || e.target === lightbox) { closeLightbox(); return; }
    const copy = e.target.closest('[data-copy]');
    if (copy) {
      const text = copy.dataset.copy;
      if (navigator.clipboard) navigator.clipboard.writeText(text).then(() => toast(`${L.copied || 'Copied'}: ${text}`)).catch(() => toast(text));
      else toast(text);
      return;
    }
    const link = e.target.closest('.copy-link');
    if (link) {
      const card = link.closest('.finding');
      const key = card ? (card.dataset.findingKey || card.dataset.id) : '';
      const url = `${location.href.split('#')[0]}#${key}`;
      if (navigator.clipboard) navigator.clipboard.writeText(url).then(() => toast(L.copiedLink || url)).catch(() => toast(url));
      else toast(url);
    }
  });
  if (lightbox) {
    lightbox.addEventListener('wheel', (e) => { e.preventDefault(); setZoom(zoom + (e.deltaY < 0 ? 0.2 : -0.2)); }, { passive: false });
    lightbox.addEventListener('dblclick', () => setZoom(zoom > 1 ? 1 : 2));
  }
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') closeLightbox();
    if (e.key === '/' && !/^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement && document.activeElement.tagName)) {
      e.preventDefault();
      if (search) search.focus();
    }
  });

  // ---------- Hash navigation ----------
  function revealFromHash() {
    const raw = (location.hash || '').replace(/^#/, '');
    if (!raw) return;
    const card = document.getElementById(raw) || cards.find(c => c.dataset.findingKey === raw);
    if (!card) return;
    card.hidden = false;
    setExpanded(card, true);
    card.scrollIntoView({ behavior: 'smooth', block: 'start' });
    card.classList.add('flash');
    setTimeout(() => card.classList.remove('flash'), 1700);
  }
  window.addEventListener('hashchange', revealFromHash);

  // ---------- Export review minutes ----------
  const exportBtn = $('#export-minutes');
  if (exportBtn) {
    exportBtn.addEventListener('click', () => {
      const lines = [`# ${L.minutesTitle || 'Review minutes'}`, '', `- ${L.minutesRun || 'Run'}: ${data.runId || ''}`, `- ${L.minutesGenerated || 'Generated'}: ${new Date().toISOString()}`, ''];
      for (const card of cards) {
        const key = card.dataset.findingKey || '';
        const s = card._review || loadState(key);
        const title = $('.finding-title', card)?.textContent || '';
        lines.push(`## ${card.dataset.id || ''} [${card.dataset.severity || ''}] ${title}`);
        lines.push(`- ${L.minutesStatus || 'Status'}: ${s.status || 'pending'}`);
        if (s.note) lines.push(`- ${L.minutesNote || 'Note'}: ${s.note}`);
        lines.push('');
      }
      const blob = new Blob([lines.join('\n')], { type: 'text/markdown;charset=utf-8' });
      const a = document.createElement('a');
      a.href = URL.createObjectURL(blob);
      a.download = `schematic-review-${data.runId || 'minutes'}.md`;
      a.click();
      URL.revokeObjectURL(a.href);
    });
  }

  if (!storageOK) {
    const hint = $('#storage-hint');
    if (hint) hint.hidden = false;
  }
  applyFilters();
  revealFromHash();
})();

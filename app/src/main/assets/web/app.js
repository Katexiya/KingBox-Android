(() => {
  'use strict';
  // Only local DOM and device input live here. Rust owns navigation, data and actions.
  const root = document.documentElement, body = document.body;
  const byId = id => id === '$html' ? root : id === '$body' ? body : document.getElementById(id);
  const pages = byId('pages'), dock = document.querySelector('.dock');
  const top = byId('topbar'), sky = document.querySelector('.sky');
  const dialogs = Array.from(document.querySelectorAll('[role="dialog"]'));
  const timers = new Map(), openers = new Map();
  const preferences = ['kb.ui.art', 'kb.ui.theme', 'kb.ui.night', 'kb.music.fav', 'kb.music.recent'];
  let channel, noticeTimer, dragging, ready = false, pendingOffset, pendingFocus, barColors, front;
  let dockChanged = true;
  // Apply saved colours before the asynchronous boot response. The engine
  // validates the stored choices and supplies the definitive theme at boot.
  try {
    const art = localStorage.getItem('kb.ui.art');
    if (art) root.dataset.art = art;
    const theme = localStorage.getItem('kb.ui.theme');
    if (theme) root.dataset.theme = theme;
    if (localStorage.getItem('kb.ui.night') === '1') root.dataset.night = '1';
  } catch (e) {
    console.warn('无法预读外观偏好', e.message);
  }
  const reduced = window.matchMedia('(prefers-reduced-motion: reduce)');
  // The cover runs natively during the real load. The page is interactive on
  // this very message. Only live controls move, without a screenshot or timer.
  function mountHome() {
    if (ready) return;
    ready = true;
    body.removeAttribute('inert');
    root.classList.add('mounted');
    channel.postMessage('mounted');
    if (reduced.matches || !top.animate || body.dataset.screen !== 'download') return;
    const duration = Math.min(310, performance.now() * .52);
    function arrive(el, lift, part) {
      el.animate([
        {opacity: .4, transform: 'translateY(' + lift + 'px) scale(.987)'},
        {opacity: 1, transform: 'none'}
      ], {duration: duration * part, easing: 'cubic-bezier(.18,.72,.23,1)'});
    }
    arrive(top, 5, .72);
    arrive(visible.querySelector('.hero'), 5, .72);
    arrive(visible.querySelector('.composer'), 10, .86);
    arrive(visible.querySelector('.section-head'), 13, .94);
    arrive(visible.querySelector('.platforms'), 13, .94);
    arrive(rail, 10, 1);
  }
  const notify = value => {
    const el = byId('notice');
    el.textContent = String(value);
    el.hidden = false;
    clearTimeout(noticeTimer);
    noticeTimer = setTimeout(() => { el.hidden = true; }, 3600);
  };
  function fault(error) {
    const reason = error && error.message || String(error);
    console.error(reason);
    if (!ready && channel) {
      body.removeAttribute('inert');
      root.classList.add('mounted');
      channel.postMessage('mounted');
    }
    notify(ready ? '操作未完成，请再试一次' : '启动未完成，请重新打开应用或更新系统 WebView');
  }
  window.addEventListener('error', e => { if (e.message) fault(e); });
  const send = (name, arg = '', extra = {}) => {
    if (!channel) return fault('尚未连接本机引擎');
    channel.postMessage(JSON.stringify({name, arg, ...extra}));
  };
  // One set of quality rows, with independent selection for each sheet.
  const qualityRows = byId('audioQualityRows');
  for (const group of document.querySelectorAll('.audio-options')) {
    group.append(qualityRows.content.cloneNode(true));
  }
  function chooseQuality(group, quality) {
    group.value = quality;
    select(group, 'quality', quality);
  }
  function event(name, arg, ids = '') {
    const fields = {};
    // The link and clipboard text must not accompany unrelated UI events.
    for (const id of ids.split(' ').filter(Boolean)) {
      const el = byId(id);
      fields[id] = el.type === 'checkbox' ? el.checked : el.value;
    }
    send(name, arg, {fields});
  }
  function bars() {
    const css = getComputedStyle(body);
    const player = byId('player').classList.contains('on');
    const status = css.getPropertyValue(player ? '--bg' : '--bar-top').trim();
    const navigation = css.getPropertyValue(player ? '--bg' : '--bar-bottom').trim();
    if (barColors !== status + navigation) {
      barColors = status + navigation;
      // Also paint behind the side cutout and Android's side navigation keys.
      const stops = player ? '' : css.getPropertyValue('--day-stops').trim();
      send('bars', status, {navigation, stops: stops ? stops.split(',').map(entry => {
        const [color, percent] = entry.trim().split(/\s+/);
        return [color, parseFloat(percent) / 100];
      }) : []});
    }
  }
  // Each screen owns its native scroll position. Keep only the threshold
  // needed by the fixed header so tab changes never read layout.
  const scrolled = new WeakSet();
  let visible = pages.querySelector('.page.on');
  function updateHeader() {
    const dim = scrolled.has(visible);
    top.classList.toggle('scrolled', dim);
    sky.classList.toggle('scrolled', dim);
  }
  function rememberScroll(page, value) {
    if ((value > 16) === scrolled.has(page)) return;
    if (value > 16) scrolled.add(page);
    else scrolled.delete(page);
    if (page === visible) updateHeader();
  }
  function measureDock() {
    const height = dock.offsetHeight + 'px';
    if (height !== body.style.getPropertyValue('--dock-height')) {
      body.style.setProperty('--dock-height', height);
    }
    dockChanged = false;
  }
  pages.addEventListener('scroll', e => {
    if (e.target.parentElement === pages) rememberScroll(e.target, e.target.scrollTop);
  }, {passive:true, capture:true});
  if ('ResizeObserver' in window) new ResizeObserver(measureDock).observe(dock);
  else window.addEventListener('resize', measureDock);
  function syncModal() {
    const next = dialogs.filter(el => el.classList.contains('on')).pop();
    if (front === next) return;
    const restore = openers.get(front);
    // Marking the previous surface inert can immediately clear focus.
    const trigger = document.activeElement.closest('button');
    const leaving = front && !front.classList.contains('on');
    if (leaving) openers.delete(front);
    for (const layer of [top, pages, dock, ...dialogs]) {
      const hidden = layer !== next && (!!next || dialogs.includes(layer));
      layer.inert = hidden;
      layer.setAttribute('aria-hidden', String(hidden));
    }
    if (next && !openers.has(next)) {
      openers.set(next, leaving ? restore : trigger);
      const box = next.querySelector('.sheet-box');
      if (box) box.scrollTop = 0;
      next.tabIndex = -1;
      next.focus({preventScroll:true});
    } else if (restore && restore.isConnected && !restore.closest('[aria-hidden="true"]')) {
      restore.focus({preventScroll:true});
    } else if (next) {
      next.focus({preventScroll:true});
    }
    front = next;
  }
  const rail = dock.querySelector('.tabbar');
  const slots = Array.from(rail.children, item => item.dataset.go);
  const sections = new Map(Array.from(pages.children, page => [page.dataset.page,page]));
  for (const page of sections.values()) {
    if (page !== visible) {
      page.inert = true;
      page.setAttribute('aria-hidden', 'true');
    }
  }
  let lens = -1, tabRevision = 0;
  function positionLens(page) {
    const index = slots.indexOf(page);
    if (index < 0 || lens === index) return;
    lens = index;
    rail.style.setProperty('--slot', String(index));
  }
  function switchPage(value) {
    const target = sections.get(value);
    if (!target) throw Error('无法打开页面');
    if (visible === target) return;
    if (visible.classList.contains('secondary') !== target.classList.contains('secondary')) bars();
    visible.inert = true;
    visible.setAttribute('aria-hidden', 'true');
    visible.classList.remove('on');
    target.inert = false;
    target.removeAttribute('aria-hidden');
    target.classList.add('on');
    visible = target;
    updateHeader();
  }
  // A tab tap changes only resident, already-authorised views. Start the
  // lens, content and artwork in one style update, before the WebMessage
  // round trip. Rust owns navigation state, data, and repeat-to-top.
  function chooseTab(button) {
    const page = button.dataset.go;
    if (!ready || !channel || front || !slots.includes(page)) return false;
    if (body.dataset.screen !== page) {
      body.dataset.screen = page;
      switchPage(page);
      select(rail, 'go', page);
    }
    send('go', page, {tabRevision: ++tabRevision});
    return true;
  }
  function select(el, key, value) {
    if (el === pages) return switchPage(value);
    if (key === 'plat' && value && visible.dataset.page === 'download' && scrolled.has(visible)) {
      // Only real switches should reposition the feed, never an account refresh.
      const selected = el.querySelector('[aria-pressed="true"]');
      if (selected && selected.dataset.plat !== value &&
          el.parentElement.getBoundingClientRect().top < top.getBoundingClientRect().bottom)
        el.parentElement.scrollIntoView({block:'start'});
    }
    if (key === 'go') {
      if (lens >= 0 && slots[lens] === value) return;
      positionLens(value);
      el = rail;
    }
    for (const item of el.querySelectorAll('[data-' + key + ']')) {
      const on = item.getAttribute('data-' + key) === value;
      item.classList.toggle('on', on);
      if (item.tagName === 'BUTTON') {
        if (key === 'go') {
          const current = on ? 'page' : 'false';
          if (item.getAttribute('aria-current') !== current) item.setAttribute('aria-current', current);
        }
        else if (item.getAttribute('aria-pressed') !== String(on)) item.setAttribute('aria-pressed', String(on));
      }
    }
  }
  // The complete result stays available to search, select-all and re-download
  // in Rust. Keep only nearby groups of buttons in the rendering tree.
  const historyList = byId('histList');
  const historyTemplate = byId('historyRow').content.firstElementChild;
  const pickTemplate = byId('historyPick').content.firstElementChild;
  const historyBatch = 12;
  let historyObserver, historyPicked;
  function clearHistory() {
    if (historyObserver) historyObserver.disconnect();
    historyObserver = historyPicked = undefined;
  }
  function historyRows(rows, editing) {
    clearHistory();
    historyPicked = new Set(rows.filter(row => row[6]).map(row => row[0]));
    const blocks = new WeakMap(), result = document.createDocumentFragment();
    function group(parent, day) {
      const title = document.createElement('h2'), card = document.createElement('div');
      title.className = 'day';
      title.textContent = day;
      card.className = 'glass group';
      parent.append(title, card);
      return card;
    }
    function fill(block) {
      const {items, singleDay} = blocks.get(block);
      let parent = block, previous;
      for (const [key, day, name, meta, note, audio] of items) {
        if (!singleDay && previous !== day) parent = group(block, day);
        previous = day;
        const row = historyTemplate.cloneNode(true);
        row.dataset.arg = key;
        row.querySelector('strong').textContent = name;
        row.querySelector('small').textContent = meta;
        row.querySelector('.kb-detail').textContent = note;
        if (audio) row.querySelector('use').setAttribute('href', '#i-music');
        if (editing) {
          row.setAttribute('aria-pressed', String(historyPicked.has(key)));
          row.replaceChild(pickTemplate.cloneNode(true), row.lastElementChild);
        }
        parent.appendChild(row);
      }
      block.style.height = '';
    }
    if (rows.length > historyBatch && 'IntersectionObserver' in window) {
      historyObserver = new IntersectionObserver((entries, observer) => {
        if (historyObserver !== observer) return;
        for (const entry of entries) {
          const block = entry.target;
          if (entry.isIntersecting) {
            if (!block.firstElementChild) fill(block);
          } else if (block.firstElementChild && entry.boundingClientRect.height > 0 &&
                     !block.contains(document.activeElement)) {
            // Preserve measured multiline heights when releasing distant rows.
            block.style.height = entry.boundingClientRect.height + 'px';
            block.textContent = '';
          }
        }
      }, {root:sections.get('history'), rootMargin:'120% 0px'});
    }
    let first = true;
    function chunk(parent, items, headings) {
      const block = document.createElement('div');
      block.className = 'history-chunk';
      blocks.set(block, {items, singleDay:headings === 0});
      if (first || !historyObserver) fill(block);
      else {
        // Single-line row, optional location line and date heading respectively.
        const height = items.reduce((n, row) => n + (row[4] ? 84 : 64), headings * 40);
        block.style.height = height + 'px';
      }
      first = false;
      parent.appendChild(block);
      if (historyObserver) historyObserver.observe(block);
    }
    // Keep one continuous card per day even if a day spans many screens.
    let batch = [], headings = 0;
    function flush() {
      if (batch.length) chunk(result, batch, headings);
      batch = [];
      headings = 0;
    }
    for (let i = 0; i < rows.length;) {
      const day = rows[i][1];
      let end = i + 1;
      while (end < rows.length && rows[end][1] === day) end++;
      if (batch.length + end - i > historyBatch) flush();
      if (end - i > historyBatch) {
        const card = group(result, day);
        for (let j = i; j < end; j += historyBatch)
          chunk(card, rows.slice(j, Math.min(end, j + historyBatch)), 0);
      } else {
        batch.push(...rows.slice(i, end));
        headings++;
      }
      i = end;
    }
    flush();
    historyList.textContent = '';
    historyList.appendChild(result);
  }
  function markup(el, html) {
    if (el === historyList) clearHistory();
    // Stable rows keep focus, images and touch targets through queue updates.
    if (!el.hasAttribute('data-keyed') || !el.firstElementChild) {
      el.innerHTML = html;
      return;
    }
    const tpl = document.createElement('template');
    tpl.innerHTML = html;
    const prior = new Map(Array.from(el.children, item => [item.dataset.row, item]));
    let index = 0;
    for (let item of Array.from(tpl.content.children)) {
      const current = prior.get(item.dataset.row);
      if (current && current.isEqualNode(item)) item = current;
      if (item !== el.children[index]) el.insertBefore(item, el.children[index] || null);
      if (current && item !== current) current.remove();
      index++;
    }
    while (el.childElementCount > index) el.lastElementChild.remove();
  }
  function taskProgress(list, changes) {
    const items = new Map(Array.from(list.children, item => [item.dataset.row, item]));
    for (const [id, [meta, phase, speed, pct]] of changes) {
      const item = items.get(id);
      if (!item) throw Error('下载任务列表不同步');
      const text = (selector, value) => {
        const node = item.querySelector(selector);
        if (node.textContent !== value) node.textContent = value;
      };
      text('.main small', meta);
      text('.kb-detail', phase);
      text('.speed', speed);
      const track = item.querySelector('.track');
      if (track.getAttribute('aria-valuenow') !== String(pct)) {
        track.setAttribute('aria-valuenow', pct);
        track.firstElementChild.style.transform = 'scaleX(' + (pct / 100) + ')';
        text('.progress b', pct + '%');
      }
    }
  }
  function apply([op, id, key, value]) {
    if (op === 'ready') return mountHome();
    if (op === 'toast') return notify(id);
    if (op === 'timer') {
      clearTimeout(timers.get(id));
      timers.delete(id);
      if (key > 0) timers.set(id, setTimeout(() => { timers.delete(id); send(id); }, key));
      return;
    }
    if (op === 'store') {
      if (!preferences.includes(id)) throw Error('不支持的偏好项');
      try { localStorage.setItem(id, key); } catch (e) { notify('设置未能保存，请检查存储空间'); }
      return;
    }
    if (op === 'systemBars') return bars();
    const el = byId(id);
    if (!el) throw Error('界面缺少元素 ' + id);
    switch (op) {
      case 'text': if (el.textContent !== key) el.textContent = key; break;
      case 'html': markup(el, key); break;
      case 'historyRows': historyRows(key, value); break;
      case 'taskProgress': taskProgress(el, key); break;
      case 'filterRows': {
        for (const row of el.children) {
          const hidden = !!key && row.dataset.provider !== key;
          if (row.hidden !== hidden) row.hidden = hidden;
        }
        break;
      }
      case 'picks': {
        const picked = new Set(key.map(String));
        if (el === historyList) historyPicked = picked;
        for (const row of el.querySelectorAll('[aria-pressed][data-arg]')) {
          const on = String(picked.has(row.dataset.arg));
          if (row.getAttribute('aria-pressed') !== on) row.setAttribute('aria-pressed', on);
        }
        break;
      }
      case 'class': {
        const changed = key === 'on' && el.classList.contains(key) !== value;
        if (changed && el.parentElement === dock) dockChanged = true;
        el.classList.toggle(key, value);
        if (changed && id === 'player') bars();
        break;
      }
      case 'show': {
        const display = key ? '' : 'none';
        if (el.style.display !== display) el.style.display = display;
        break;
      }
      case 'checked': el.checked = key; break;
      case 'disabled': el.disabled = key; break;
      case 'slide':
        if (el.animate && !window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
          for (const motion of el.getAnimations ? el.getAnimations() : []) motion.cancel();
          el.animate([
            { transform:'translateX(' + (key * 15) + '%) rotate(' + (key * 5) + 'deg) scale(.95)', opacity:.55 },
            { transform:'none', opacity:1 }
          ], { duration:380, easing:'cubic-bezier(.32,.72,0,1)' });
        }
        break;
      case 'paste':
        el.value = key.replace(/[\r\n]+/g, ' ');
        el.dispatchEvent(new Event('input',{bubbles:true}));
        break;
      case 'value':
        if (el.classList.contains('audio-options')) chooseQuality(el, key);
        else if (dragging !== el) el.value = key;
        break;
      case 'style': if (dragging !== el) el.style.setProperty(key, value); break;
      case 'attr':
        if (value === '') {
          if (el.hasAttribute(key)) el.removeAttribute(key);
        } else if (el.getAttribute(key) !== value) {
          if (key === 'src') el.style.removeProperty('visibility');
          el.setAttribute(key, value);
        }
        if (key === 'data-screen' && !window.ResizeObserver) dockChanged = true;
        if (key === 'aria-hidden' && el.inert !== (value === 'true')) el.inert = value === 'true';
        break;
      case 'focus': pendingFocus = el; break;
      case 'scroll': if (el === pages) pendingOffset = key; else el.scrollTop = key; break;
      case 'reveal': {
        const item = el.children[key];
        if (item) item.scrollIntoView({block:'nearest'});
        break;
      }
      case 'select': select(el, key, value); break;
      default: throw Error('不支持的页面操作 ' + op);
    }
  }

  window.addEventListener('message', e => {
    if (channel || !e.ports || e.ports.length !== 1) return;
    channel = e.ports[0];
    // Clear preparation styles before the engine's first systemBars style read.
    // No extra frame is requested and the usual tab transitions are still off.
    root.classList.add('connected');
    channel.onmessage = message => {
      try {
        const envelope = JSON.parse(message.data);
        const previousTap = envelope.tabRevision && envelope.tabRevision < tabRevision;
        for (const operation of envelope.ops) {
          // Preserve data and task updates even when another tap already
          // superseded this tab. Never jump back or scroll the newer tab.
          if (previousTap && ((operation[1] === '$body' && ['data-screen','go'].includes(operation[2]))
              || operation[1] === 'pages')) continue;
          apply(operation);
        }
        if (dockChanged && !window.ResizeObserver) measureDock();
        if (pendingOffset !== undefined) {
          visible.scrollTop = pendingOffset;
          rememberScroll(visible, pendingOffset);
          pendingOffset = undefined;
        }
        syncModal();
        // Closing a dialog and focusing an input must happen in that order.
        if (pendingFocus) {
          pendingFocus.focus({preventScroll:false});
          pendingFocus = undefined;
        }
      } catch (err) { fault(err); }
    };
    const storage = {};
    try {
      const legacy = JSON.parse(e.data || '{}');
      // The native window already knows the last applied palette. Do not
      // replace it with an older localStorage value while handing off to Rust.
      if (legacy.launchNight === '0' || legacy.launchNight === '1') {
        storage['kb.ui.night'] = root.dataset.night = legacy.launchNight;
      }
      for (const name of preferences) {
        if (name in storage) continue;
        if (localStorage.getItem(name) === null && typeof legacy[name] === 'string')
          localStorage.setItem(name, legacy[name]);
        storage[name] = localStorage.getItem(name);
      }
    } catch (err) { notify('暂时无法读取设置，已使用默认外观'); }
    send('boot', '', {storage});
  });

  document.addEventListener('click', e => {
    if (e.target.classList.contains('sheet')) return send('dismiss');
    const option = e.target.closest('button[data-quality]');
    if (option) {
      chooseQuality(option.parentElement, option.dataset.quality);
      if (option.closest('#pDlSheet[data-intent="share"]')) event('downloadOne', '', 'pDlQuality');
      return;
    }
    const button = e.target.closest('[data-action]');
    if (!button || button.disabled) return;
    if (document.activeElement.matches('.entry input')) document.activeElement.blur();
    if (button.parentElement === rail && chooseTab(button)) return;
    event(button.dataset.action, button.dataset.arg || '', button.dataset.fields);
  });
  document.addEventListener('change', e => {
    const el = e.target;
    if (el.dataset.change) event(el.dataset.change, '', el.id);
  });
  document.addEventListener('input', e => {
    const el = e.target;
    if (el.type === 'range') el.style.setProperty('--seek-pct', el.valueAsNumber * 100 / Number(el.max) + '%');
    if (el.dataset.input && !e.isComposing) event(el.dataset.input, '', el.id);
  });
  document.addEventListener('compositionend', e => {
    const el = e.target;
    if (el.dataset.input) event(el.dataset.input, '', el.id);
  });
  document.addEventListener('keydown', e => {
    if (e.key === 'Escape') { e.preventDefault(); send('back'); }
    if (e.key === 'Enter' && !e.isComposing && e.target.dataset.enter) {
      e.preventDefault();
      e.target.blur();
      event(e.target.dataset.enter, '', e.target.id);
    }
  });
  document.addEventListener('error', e => {
    const img = e.target;
    if (img.tagName === 'IMG') {
      img.style.visibility = 'hidden';
      if (img.dataset.fallback) byId(img.dataset.fallback).style.display = '';
    }
  }, true);
  document.addEventListener('pointerdown', e => { if (e.target.type === 'range') dragging = e.target; });
  ['pointerup','pointercancel'].forEach(type => document.addEventListener(type, () => { dragging = null; }));

  // Don't capture taps until a drag wins its axis. This keeps play, skip
  // and artwork taps native and allows the OS to cancel vertical scrolling.
  for (const surface of document.querySelectorAll('[data-swipe],[data-dismiss],[data-flip]')) {
    const panel = surface.dataset.dismiss ? surface.closest('.sheet-box') : surface;
    const swipe = surface.dataset.swipe;
    const horizontal = !!(surface.dataset.flip || swipe);
    const threshold = .30;
    let origin, moved, suppress = false, exit;
    function restore() {
      if (exit) { exit.cancel(); exit = undefined; }
      panel.style.removeProperty('transition');
      panel.style.removeProperty('transform');
      panel.style.removeProperty('opacity');
    }
    if (swipe) {
      // Ignore a stale animation when another song replaces this bar.
      new MutationObserver(() => {
        if (!panel.classList.contains('on') ||
            origin && origin.epoch !== panel.dataset.epoch ||
            exit && exit.epoch !== panel.dataset.epoch) {
          origin = undefined;
          restore();
        }
      }).observe(panel, {attributes:true, attributeFilter:['class','data-epoch']});
      panel.addEventListener('keydown', e => {
        if (e.key === 'Delete') {
          e.preventDefault();
          send(swipe, panel.dataset.epoch);
        }
      });
    }
    surface.addEventListener('pointerdown', e => {
      if (!e.isPrimary) { origin = undefined; if (!exit) restore(); return; }
      if (e.button !== 0 || exit) return;
      suppress = false;
      origin = {x:e.clientX, y:e.clientY, id:e.pointerId, epoch:panel.dataset.epoch,
        control:swipe && e.target.closest('button[data-action]')};
      moved = 0;
    });
    surface.addEventListener('pointermove', e => {
      if (!origin || e.pointerId !== origin.id) return;
      const dx = e.clientX - origin.x, dy = e.clientY - origin.y;
      moved = horizontal ? dx : Math.max(0, dy);
      if (!suppress) {
        if (Math.max(Math.abs(dx), Math.abs(dy)) < 7) return;
        if (Math.abs(moved) <= Math.abs(horizontal ? dy : dx)) {
          origin = undefined;
          return;
        }
        suppress = true;
        if (swipe) {
          origin.bounds = panel.getBoundingClientRect();
          for (const motion of panel.getAnimations ? panel.getAnimations() : [])
            if (motion.animationName === 'arrive') motion.cancel();
        }
        surface.setPointerCapture(e.pointerId);
        panel.style.transition = 'none';
      }
      if (swipe) {
        panel.style.transform = 'translate3d(' + moved + 'px,0,0)';
        panel.style.opacity = String(1 - .5 * Math.min(1, Math.abs(moved) / origin.bounds.width));
      } else {
        panel.style.transform = horizontal ? 'translateX(' + moved * .28 + 'px)' : 'translateY(' + moved + 'px)';
      }
    });
    const end = e => {
      // Touch implicitly captures the child button. Its bubbling "lost"
      // is the handoff to us, not a cancellation of our own drag.
      if (e.type === 'lostpointercapture' && e.target !== surface) return;
      if (!origin || e.pointerId !== origin.id) return;
      const drag = origin;
      origin = undefined;
      const released = e.type === 'pointerup';
      if (!suppress) {
        // Chromium can suppress the first synthesized click after a fling.
        // Commit a stationary finger tap once on release. Mouse, keyboard
        // and accessibility activation still use the normal click handler.
        if (swipe && released && e.pointerType === 'touch' && drag.control &&
            !drag.control.disabled && Math.hypot(e.clientX-drag.x,e.clientY-drag.y) < 7) {
          suppress = true;
          drag.control.click();
        }
        return;
      }
      if (swipe && released) moved = e.clientX - drag.x;
      if (swipe && released && Math.abs(moved) >= drag.bounds.width * threshold) {
        const target = moved < 0 ? -drag.bounds.right : innerWidth - drag.bounds.left;
        const finish = () => {
          if (panel.classList.contains('on') && drag.epoch === panel.dataset.epoch)
            send(swipe, drag.epoch);
        };
        if (reduced.matches || !panel.animate) {
          panel.style.opacity = '0';
          finish();
        } else {
          exit = panel.animate([
            {transform:panel.style.transform, opacity:panel.style.opacity},
            {transform:'translate3d(' + target + 'px,0,0)', opacity:0}
          ], {duration:190, easing:'cubic-bezier(.2,.64,.38,1)', fill:'forwards'});
          exit.epoch = drag.epoch;
          exit.onfinish = finish;
        }
        return;
      }
      restore();
      if (!released || swipe) return;
      if (horizontal && Math.abs(moved) > 40)
        send(surface.dataset.flip.split(' ')[moved > 0 ? 0 : 1]);
      if (!horizontal && moved > Math.min(85, panel.offsetHeight * .45)) send(surface.dataset.dismiss);
    };
    for (const type of ['pointerup','pointercancel','lostpointercapture'])
      surface.addEventListener(type, end);
    surface.addEventListener('click', e => {
      if (exit || (suppress && e.detail !== 0)) {
        e.stopPropagation();
        e.preventDefault();
        suppress = false;
      }
    }, true);
  }

  // Horizontal swipe across the three main tabs (video / music / history).
  {
    const edgeMargin = 24;
    let tabSwipe, suppressTabClick = false;
    function hasHorizontalScroller(el) {
      for (let node = el; node && node !== pages; node = node.parentElement) {
        if (node.scrollWidth > node.clientWidth + 2) {
          const ox = getComputedStyle(node).overflowX;
          if (ox === 'auto' || ox === 'scroll') return true;
        }
      }
      return false;
    }
    function resetSwipePage(page) {
      if (!page) return;
      page.style.removeProperty('transition');
      page.style.removeProperty('transform');
    }
    pages.addEventListener('pointerdown', e => {
      if (!e.isPrimary || e.button !== 0 || dragging || !ready || !channel || front) {
        tabSwipe = undefined;
        return;
      }
      const current = slots.indexOf(body.dataset.screen);
      if (current < 0 || e.clientX < edgeMargin || e.clientX > innerWidth - edgeMargin) return;
      if (e.target.closest('input,textarea,select,[data-swipe],[data-flip],[data-dismiss]')) return;
      if (hasHorizontalScroller(e.target)) return;
      suppressTabClick = false;
      tabSwipe = {x:e.clientX, y:e.clientY, t:Date.now(), id:e.pointerId, index:current, page:visible, locked:false, dx:0};
    });
    pages.addEventListener('pointermove', e => {
      if (!tabSwipe || e.pointerId !== tabSwipe.id) return;
      const dx = e.clientX - tabSwipe.x, dy = e.clientY - tabSwipe.y;
      if (!tabSwipe.locked) {
        if (Math.max(Math.abs(dx), Math.abs(dy)) < 10) return;
        if (Math.abs(dx) <= Math.abs(dy) * 1.25) {
          tabSwipe = undefined;
          return;
        }
        const next = tabSwipe.index + (dx < 0 ? 1 : -1);
        if (next < 0 || next >= slots.length) {
          tabSwipe = undefined;
          return;
        }
        tabSwipe.locked = true;
        suppressTabClick = true;
        try { pages.setPointerCapture(e.pointerId); } catch (_) {}
        if (!reduced.matches) tabSwipe.page.style.transition = 'none';
      }
      tabSwipe.dx = dx;
      const target = tabSwipe.index + (dx < 0 ? 1 : -1);
      if (!reduced.matches) {
        const factor = (target >= 0 && target < slots.length) ? .32 : .10;
        tabSwipe.page.style.transform = 'translate3d(' + (dx * factor) + 'px,0,0)';
      }
    });
    const finishTabSwipe = e => {
      if (e.type === 'lostpointercapture' && e.target !== pages) return;
      if (!tabSwipe || e.pointerId !== tabSwipe.id) return;
      const drag = tabSwipe;
      tabSwipe = undefined;
      if (!drag.locked) return;
      const released = e.type === 'pointerup';
      const dx = released ? (e.clientX - drag.x) : drag.dx;
      const dt = Date.now() - drag.t;
      resetSwipePage(drag.page);
      if (!released) return;
      const next = drag.index + (dx < 0 ? 1 : -1);
      const enough = Math.abs(dx) >= Math.min(72, innerWidth * .18) || (Math.abs(dx) >= 34 && dt < 260);
      if (enough && next >= 0 && next < slots.length && rail.children[next]) {
        chooseTab(rail.children[next]);
      }
    };
    for (const type of ['pointerup', 'pointercancel', 'lostpointercapture'])
      pages.addEventListener(type, finishTabSwipe);
    pages.addEventListener('click', e => {
      if (suppressTabClick && e.detail !== 0) {
        e.stopPropagation();
        e.preventDefault();
        suppressTabClick = false;
      }
    }, true);
  }
})();

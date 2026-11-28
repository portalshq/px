// px viewer: browse a repository and preview assets. Polling is scoped to the
// current leaf (a directory or a single file): each tick asks only for the
// branch tip and refetches the leaf when the tip moved.

import { ApiError, fileUrl, get, initialRepo, previewKind } from './api.js';

const POLL_MS = 5000;
const MAX_POLL_MS = 60000;
const MAX_TEXT_BYTES = 2 * 1024 * 1024;
const MAX_CHANGES = 50;

const els = {
  repoSelect: document.getElementById('repo-select'),
  branchSelect: document.getElementById('branch-select'),
  breadcrumb: document.getElementById('breadcrumb'),
  status: document.getElementById('status'),
  browser: document.getElementById('browser'),
  empty: document.getElementById('empty'),
  listing: document.getElementById('listing'),
  listingBody: document.querySelector('#listing tbody'),
  preview: document.getElementById('preview'),
  changesEmpty: document.getElementById('changes-empty'),
  changesList: document.getElementById('changes-list'),
};

const state = {
  repo: '',
  branch: '',
  path: '',
  kind: 'dir',
  headTip: '',
  listTip: '',
  previewAddress: '',
  changes: [],
  failures: 0,
  timer: null,
  generation: 0,
};

function el(tag, attributes = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attributes)) {
    if (key === 'class') node.className = value;
    else if (key.startsWith('on')) node.addEventListener(key.slice(2), value);
    else node.setAttribute(key, value);
  }
  for (const child of children) node.append(child);
  return node;
}

const parentOf = (path) => (path.includes('/') ? path.slice(0, path.lastIndexOf('/')) : '');
const leafName = (path) => path.slice(path.lastIndexOf('/') + 1);

function setStatus(text, stale = false) {
  els.status.textContent = text;
  els.status.classList.toggle('stale', stale);
}

function describeError(error) {
  if (error instanceof ApiError) {
    if (error.code === 'UNAUTHORIZED') return 'Your viewer session has ended. Please reopen the viewer from px or your account.';
    if (error.code === 'FORBIDDEN') return 'You do not have access to this repository. Please run `px auth login` or ask a team owner for access.';
    return error.message;
  }
  return 'Something went wrong while loading the repository.';
}

function showMessage(text) {
  els.listing.hidden = true;
  els.preview.hidden = true;
  els.empty.hidden = false;
  els.empty.textContent = text;
}

function readHash() {
  const hash = new URLSearchParams(location.hash.slice(1));
  return { repo: hash.get('repo') || '', branch: hash.get('branch') || '', path: hash.get('path') || '' };
}

function writeHash() {
  const hash = new URLSearchParams({ repo: state.repo, branch: state.branch });
  if (state.path) hash.set('path', state.path);
  history.replaceState(null, '', `#${hash}`);
}

function renderBreadcrumb() {
  els.breadcrumb.replaceChildren();
  const segments = state.path ? state.path.split('/') : [];
  const crumb = (label, path, kind) =>
    el('button', { class: 'crumb', type: 'button', onclick: () => navigate(path, kind) }, label);
  els.breadcrumb.append(crumb(els.repoSelect.selectedOptions[0]?.textContent || state.repo || 'repository', '', 'dir'));
  segments.forEach((segment, index) => {
    const path = segments.slice(0, index + 1).join('/');
    els.breadcrumb.append(el('span', { class: 'sep', 'aria-hidden': 'true' }, '/'));
    els.breadcrumb.append(crumb(segment, path, index === segments.length - 1 ? state.kind : 'dir'));
  });
}

function renderDirectory(entries) {
  const children = entries
    .filter((entry) => entry.path !== state.path && parentOf(entry.path) === state.path)
    .sort((a, b) => (a.kind === b.kind ? a.path.localeCompare(b.path) : a.kind === 'directory' ? -1 : 1));
  els.preview.hidden = true;
  els.empty.hidden = children.length > 0;
  els.empty.textContent = 'This location is empty.';
  els.listing.hidden = children.length === 0;
  els.listingBody.replaceChildren(
    ...children.map((entry) => {
      const kind = entry.kind === 'directory' ? 'dir' : 'file';
      const open = () => navigate(entry.path, kind);
      return el(
        'tr',
        {},
        el('td', {}, el('button', { class: `entry ${kind}`, type: 'button', onclick: open }, leafName(entry.path))),
        el('td', { class: 'muted' }, entry.kind),
      );
    }),
  );
}

const MODEL_VIEWER_URL = 'https://cdn.jsdelivr.net/npm/@google/model-viewer@4.3.1/dist/model-viewer.min.js';
const GSPLAT_URL = 'https://cdn.jsdelivr.net/npm/gsplat@1.2.9/dist/index.es.min.js';
const MODEL_FALLBACK = 'The 3D preview could not be loaded. Please download the model to inspect it.';

async function renderText(url, container) {
  try {
    const response = await fetch(url, { credentials: 'same-origin', cache: 'no-store' });
    if (!response.ok) throw new Error('unavailable');
    const length = Number(response.headers.get('content-length') || 0);
    if (length > MAX_TEXT_BYTES) {
      container.append(el('p', { class: 'muted' }, 'This file is too large to preview. Please download it instead.'));
      return;
    }
    container.append(el('pre', { class: 'code' }, await response.text()));
  } catch (ignored) {
    container.append(el('p', { class: 'muted' }, 'The text preview could not be loaded.'));
  }
}

async function renderModel(url, container) {
  try {
    await import(MODEL_VIEWER_URL);
    container.append(el('model-viewer', { src: url, 'camera-controls': '', 'auto-rotate': '', class: 'model' }));
  } catch (ignored) {
    container.append(el('p', { class: 'muted' }, MODEL_FALLBACK));
  }
}

async function renderSplat(url, container) {
  try {
    const SPLAT = await import(GSPLAT_URL);
    const scene = new SPLAT.Scene();
    const camera = new SPLAT.Camera();
    const renderer = new SPLAT.WebGLRenderer();
    const controls = new SPLAT.OrbitControls(camera, renderer.canvas);
    renderer.canvas.classList.add('splat');
    container.append(renderer.canvas);
    await SPLAT.Loader.LoadAsync(url, scene, () => {});
    const frame = () => {
      if (!renderer.canvas.isConnected) return;
      controls.update();
      renderer.render(scene, camera);
      requestAnimationFrame(frame);
    };
    requestAnimationFrame(frame);
  } catch (ignored) {
    container.append(el('p', { class: 'muted' }, MODEL_FALLBACK));
  }
}

function renderFile(entry) {
  els.listing.hidden = true;
  els.empty.hidden = true;
  els.preview.hidden = false;
  if (!entry) {
    els.preview.replaceChildren(el('p', { class: 'muted' }, 'This file does not exist at the latest revision.'));
    state.previewAddress = '';
    return;
  }
  if (entry.content_address === state.previewAddress) return;
  state.previewAddress = entry.content_address;
  const base = { repo: state.repo, address: entry.content_address, name: entry.path };
  const url = fileUrl(base);
  const container = el('div', { class: 'media' });
  const kind = previewKind(entry.path);
  if (kind === 'image') container.append(el('img', { src: url, alt: leafName(entry.path) }));
  else if (kind === 'video') container.append(el('video', { src: url, controls: '', preload: 'metadata' }));
  else if (kind === 'audio') container.append(el('audio', { src: url, controls: '' }));
  else if (kind === 'text') renderText(url, container);
  else if (kind === 'model') renderModel(url, container);
  else if (kind === 'splat') renderSplat(url, container);
  else container.append(el('p', { class: 'muted' }, 'No preview is available for this file type.'));
  els.preview.replaceChildren(
    el('div', { class: 'preview-head' }, el('h2', {}, leafName(entry.path)), el('a', { class: 'button', href: fileUrl({ ...base, download: true }) }, 'Download')),
    container,
  );
}

async function refreshLeaf(knownHead) {
  const generation = state.generation;
  const head = knownHead || (await get('head', { repo: state.repo, branch: state.branch }));
  const directory = state.kind === 'dir' ? state.path : parentOf(state.path);
  const listing = await get('tree', { repo: state.repo, branch: state.branch, path: directory, depth: 1 });
  if (generation !== state.generation) return;
  state.headTip = head.tip;
  state.listTip = listing.tip;
  if (state.kind === 'dir') renderDirectory(listing.entries);
  else renderFile(listing.entries.find((entry) => entry.path === state.path && entry.kind === 'file'));
}

function inLeaf(path) {
  if (state.kind === 'file') return path === state.path;
  return !state.path || path === state.path || path.startsWith(`${state.path}/`);
}

async function recordChanges(from, to) {
  const { changes } = await get('diff', { repo: state.repo, from, to });
  const scoped = changes.filter((change) => inLeaf(change.path) || (change.path_from && inLeaf(change.path_from)));
  const when = new Date();
  state.changes = [...scoped.map((change) => ({ when, change })), ...state.changes].slice(0, MAX_CHANGES);
  renderChanges();
}

function renderChanges() {
  els.changesEmpty.hidden = state.changes.length > 0;
  els.changesList.replaceChildren(
    ...state.changes.map(({ when, change }) =>
      el(
        'li',
        {},
        el('span', { class: `badge ${change.action}` }, change.action),
        change.action === 'delete'
          ? el('span', {}, change.path)
          : el('button', { class: 'link', type: 'button', onclick: () => navigate(change.path, change.kind === 'directory' ? 'dir' : 'file') }, change.path),
        el('time', { class: 'muted', datetime: when.toISOString() }, when.toLocaleTimeString()),
      ),
    ),
  );
}

function stopPolling() {
  clearTimeout(state.timer);
  state.timer = null;
}

function schedule() {
  stopPolling();
  if (document.hidden) return;
  const delay = Math.min(POLL_MS * 2 ** state.failures, MAX_POLL_MS);
  state.timer = setTimeout(tick, delay);
}

async function tick() {
  const generation = state.generation;
  try {
    const head = await get('head', { repo: state.repo, branch: state.branch });
    if (generation !== state.generation) return;
    if (head.tip !== state.headTip) {
      const previous = state.listTip;
      await refreshLeaf(head);
      if (generation !== state.generation) return;
      if (previous && previous !== state.listTip) await recordChanges(previous, state.listTip);
    }
    state.failures = 0;
    setStatus(`Live · ${head.tip.slice(0, 8)}`);
  } catch (error) {
    if (generation !== state.generation) return;
    state.failures += 1;
    setStatus(describeError(error), true);
  }
  schedule();
}

async function navigate(path, kind) {
  stopPolling();
  state.generation += 1;
  state.path = path;
  state.changes = [];
  state.previewAddress = '';
  state.failures = 0;
  renderChanges();
  try {
    if (!kind) {
      const entries = path ? (await get('tree', { repo: state.repo, branch: state.branch, path: parentOf(path), depth: 1 })).entries : [];
      kind = entries.some((entry) => entry.path === path && entry.kind === 'file') ? 'file' : 'dir';
    }
    state.kind = kind;
    writeHash();
    renderBreadcrumb();
    await refreshLeaf();
    setStatus(`Live · ${state.headTip.slice(0, 8)}`);
  } catch (error) {
    showMessage(describeError(error));
    setStatus('Unavailable', true);
  }
  schedule();
}

async function selectRepo(repo, preferredBranch, path) {
  state.repo = repo;
  const { branches } = await get('branches', { repo });
  els.branchSelect.replaceChildren(...branches.map((branch) => el('option', { value: branch.name }, branch.name)));
  const names = branches.map((branch) => branch.name);
  state.branch = names.includes(preferredBranch) ? preferredBranch : names.includes('main') ? 'main' : names[0] || '';
  els.branchSelect.value = state.branch;
  if (!state.branch) {
    showMessage('This repository has no branches yet.');
    return;
  }
  await navigate(path || '', path ? undefined : 'dir');
}

async function boot() {
  try {
    const { repos } = await get('repos');
    if (repos.length === 0) {
      showMessage('No repositories are available. Please create or link a repository first.');
      setStatus('No repositories', true);
      return;
    }
    els.repoSelect.replaceChildren(...repos.map((repo) => el('option', { value: repo.name }, repo.label || repo.name)));
    const wanted = readHash();
    const names = repos.map((repo) => repo.name);
    const repo = [wanted.repo, initialRepo].find((name) => name && names.includes(name)) || names[0];
    els.repoSelect.value = repo;
    await selectRepo(repo, wanted.repo === repo ? wanted.branch : '', wanted.repo === repo ? wanted.path : '');
  } catch (error) {
    showMessage(describeError(error));
    setStatus('Unavailable', true);
  }
}

els.repoSelect.addEventListener('change', () => selectRepo(els.repoSelect.value, '', '').catch((error) => showMessage(describeError(error))));
els.branchSelect.addEventListener('change', () => {
  state.branch = els.branchSelect.value;
  navigate('', 'dir');
});
document.addEventListener('visibilitychange', () => {
  if (document.hidden) stopPolling();
  else if (state.repo) tick();
});

boot();

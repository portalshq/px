// API client for the px viewer. The API base defaults to the same-origin
// `/api/v1`; an embedding page may pass `?api=/some/relative/path`. Only
// same-origin absolute paths are honored so a crafted link cannot redirect
// authenticated requests to another origin.

const params = new URLSearchParams(location.search);

function resolveApiBase() {
  const requested = params.get('api');
  const safe = requested && /^\/(?!\/)[A-Za-z0-9._~\-/]*$/.test(requested);
  return (safe ? requested : '/api/v1').replace(/\/$/, '');
}

export const apiBase = resolveApiBase();
export const initialRepo = params.get('repo') || '';

export class ApiError extends Error {
  constructor(message, code, status) {
    super(message);
    this.name = 'ApiError';
    this.code = code;
    this.status = status;
  }
}

function query(values) {
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(values)) {
    if (value !== undefined && value !== null && value !== '') search.set(key, String(value));
  }
  return search.toString();
}

export async function get(route, values = {}) {
  let response;
  try {
    response = await fetch(`${apiBase}/${route}?${query(values)}`, {
      credentials: 'same-origin',
      cache: 'no-store',
      headers: { Accept: 'application/json' },
    });
  } catch (cause) {
    throw new ApiError('The viewer server could not be reached.', 'NETWORK', 0);
  }
  if (!response.ok) {
    let body = {};
    try {
      body = await response.json();
    } catch (ignored) {
      // Non-JSON error bodies fall through to the status text.
    }
    throw new ApiError(body.error || response.statusText, body.code || 'ERROR', response.status);
  }
  return response.json();
}

export function fileUrl({ repo, address, name, download = false }) {
  return `${apiBase}/file?${query({ repo, address, name, download: download ? 'true' : '' })}`;
}

const PREVIEW_BY_EXTENSION = {
  image: ['png', 'jpg', 'jpeg', 'gif', 'webp', 'avif'],
  video: ['mp4', 'm4v', 'webm', 'mov'],
  audio: ['mp3', 'wav', 'ogg', 'oga', 'm4a', 'flac'],
  text: ['txt', 'md', 'yaml', 'yml', 'toml', 'json', 'csv', 'log', 'rs', 'ts', 'tsx', 'js', 'jsx', 'py', 'sh', 'css', 'xml', 'srt', 'vtt', 'ini', 'cfg'],
  model: ['glb', 'gltf'],
  splat: ['splat', 'ply'],
};

export function previewKind(name) {
  const leaf = name.split('/').pop() || '';
  const extension = leaf.includes('.') ? leaf.split('.').pop().toLowerCase() : '';
  for (const [kind, extensions] of Object.entries(PREVIEW_BY_EXTENSION)) {
    if (extensions.includes(extension)) return kind;
  }
  return 'none';
}

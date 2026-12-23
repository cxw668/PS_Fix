#!/usr/bin/env node
// Image Editor local development server: serves the built browser site from dist/web and
// reverse-proxies /api/ and /medagen/ the way packaging/web/nginx.conf does, for machines without
// nginx.
//
// Usage (after `trunk build --release` in apps/photocraft-web):
//   node service.mjs                 # http://127.0.0.1:8080/ , site root dist/web
//   node service.mjs --port 9000
//   node service.mjs --root dist/web --host 0.0.0.0
//   node service.mjs --platform http://127.0.0.1:5173   # a platform running locally
//   PORT=9000 ROOT=dist/web node service.mjs
//
// Needs Node 18 or newer (global fetch). No npm packages.
//
// URL fields, as in NGINX:
//   /?env=dev|sit|uat|prd&access_token=...   selects the API backend; the app reads both and
//                                             falls back to localStorage for access_token.
//   /api/... with X-Platform-Env: dev         proxies to that backend, Host and SNI included;
//   (the query `env` form still names a backend, for older callers).
//   /medagen/...                              the generated images' media path, on the same backend
//                                             (the app shows pictures with <img> and imports them
//                                             through this path).
//
// `--platform <url>` (or PLATFORM) sends both paths to one origin whatever `env` says: the
// development setup, where the platform and this sub-app both run locally and the platform's
// router shows this app in an iframe.
//
// Static behaviour mirrors the NGINX site: hashed assets are immutable, index.html is
// revalidated, a missing file is a real 404 (never an HTML fallback), and .wasm is served as
// application/wasm. The boot loader's split parts are not served here; dist/web holds the app
// as one .wasm, which is what local development needs.

import { createServer } from 'node:http';
import { createReadStream } from 'node:fs';
import { stat } from 'node:fs/promises';
import { extname, join, normalize, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = fileURLToPath(new URL('.', import.meta.url));

function option(name, fallback) {
  const i = process.argv.indexOf(`--${name}`);
  if (i >= 0 && process.argv[i + 1]) return process.argv[i + 1];
  const inline = process.argv.find(a => a.startsWith(`--${name}=`));
  if (inline) return inline.slice(name.length + 3);
  return process.env[name.toUpperCase()] ?? fallback;
}

const PORT = Number(option('port', '8080'));
const HOST = option('host', '127.0.0.1');
const ROOT = resolve(HERE, option('root', 'dist/web'));
// One origin for both proxied paths, whatever `env` says: a platform running on this machine.
// A bare `host:port` is taken as http.
const platform = option('platform', '').trim().replace(/\/+$/, '');
const PLATFORM = platform && !/^[a-z][a-z0-9+.-]*:\/\//i.test(platform) ? `http://${platform}` : platform;

if (!Number.isInteger(PORT) || PORT < 1 || PORT > 65535) {
  console.error(`invalid port ${option('port', '8080')}; pass --port 1-65535`);
  process.exit(1);
}

// Same map as packaging/web/nginx.conf: the `X-Platform-Env` header picks the backend, prd by
// default (the query `env` field is the legacy form).
const BACKENDS = {
  dev: 'https://mediagen-dev2.aiaazure.biz',
  sit: 'https://mediagen-sit2.aiaazure.biz',
  uat: 'https://mediagen-uat.aiaazure.biz',
  prd: 'https://mediagen.aiaazure.biz',
};
const DEFAULT_ENV = 'prd';

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.wasm': 'application/wasm',
  '.json': 'application/json; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.txt': 'text/plain; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.gif': 'image/gif',
  '.webp': 'image/webp',
  '.ico': 'image/x-icon',
  '.woff': 'font/woff',
  '.woff2': 'font/woff2',
  '.ttf': 'font/ttf',
  '.otf': 'font/otf',
  '.map': 'application/json; charset=utf-8',
};

function contentType(file) {
  // Trunk's split parts have a server-unknown extension and must stay opaque bytes.
  if (/\.part-[a-z]+$/i.test(file)) return 'application/octet-stream';
  return MIME[extname(file).toLowerCase()] ?? 'application/octet-stream';
}

function cacheControl(file, pathname) {
  if (pathname === '/' || /\/index\.html$/.test(pathname)) return 'no-cache';
  // Trunk content-hashes the wasm-bindgen glue and the module; parts keep that hash too.
  if (/-[0-9a-f]{8,}(_bg)?\.(js|wasm)$/i.test(file) || /\.part-[a-z]+$/i.test(file)) {
    return 'public, max-age=31536000, immutable';
  }
  return 'no-cache';
}

function cors(res, req) {
  const origin = req.headers.origin;
  res.setHeader('Access-Control-Allow-Origin', origin || '*');
  res.setHeader('Access-Control-Allow-Credentials', 'true');
  res.setHeader('Vary', 'Origin');
}

function preflight(res, req) {
  cors(res, req);
  res.setHeader('Access-Control-Allow-Methods', 'GET, POST, PUT, DELETE, PATCH, OPTIONS');
  const asked = req.headers['access-control-request-headers'];
  if (asked) res.setHeader('Access-Control-Allow-Headers', asked);
  res.setHeader('Access-Control-Max-Age', '86400');
  res.setHeader('Content-Length', '0');
  res.writeHead(204);
  res.end();
}

const HOP_BY_HOP = new Set([
  'connection',
  'keep-alive',
  'proxy-authenticate',
  'proxy-authorization',
  'te',
  'trailer',
  'transfer-encoding',
  'upgrade',
]);

async function proxy(req, res) {
  if (req.method === 'OPTIONS') {
    preflight(res, req);
    return;
  }
  const incoming = new URL(req.url, 'http://localhost');
  // The app carries the page's env as this header so its API call is a bare path; the query form
  // is the legacy selector, kept for older callers.
  const env = (req.headers['x-platform-env'] || incoming.searchParams.get('env') || '').trim().toLowerCase();
  // `--platform` names the platform running on this machine; otherwise `env` picks the backend.
  const base = PLATFORM || BACKENDS[env] || BACKENDS[DEFAULT_ENV];
  // The URI, query string and body pass through unchanged, as NGINX `proxy_pass` does.
  const target = new URL(base + incoming.pathname + incoming.search);
  const headers = {};
  for (const [name, value] of Object.entries(req.headers)) {
    if (!HOP_BY_HOP.has(name) && value !== undefined) headers[name] = value;
  }
  // The backend expects its own host name; NGINX sets it explicitly.
  headers.host = target.host;
  // No body on GET/HEAD/DELETE; stream everything else as it arrives.
  const hasBody = !['GET', 'HEAD', 'DELETE', 'OPTIONS'].includes(req.method);
  let upstream;
  try {
    upstream = await fetch(target, {
      method: req.method,
      headers,
      body: hasBody ? req : undefined,
      // Node's fetch requires this when streaming a request body.
      duplex: hasBody ? 'half' : undefined,
      redirect: 'manual',
      signal: AbortSignal.timeout(60000),
    });
  } catch (error) {
    console.error(`proxy ${req.method} ${req.url} -> ${target.href}: ${error.message}`);
    res.writeHead(502, { 'Content-Type': 'text/plain; charset=utf-8' });
    res.end(`Bad Gateway: ${error.message}\n`);
    return;
  }
  for (const [name, value] of upstream.headers) {
    if (name === 'access-control-allow-origin' || name === 'access-control-allow-credentials' || name === 'set-cookie' || HOP_BY_HOP.has(name)) {
      continue;
    }
    res.setHeader(name, value);
  }
  // Cookies pass through unchanged; a combined header would break repeated Set-Cookie values.
  if (typeof upstream.headers.getSetCookie === 'function') {
    const cookies = upstream.headers.getSetCookie();
    if (cookies.length) res.setHeader('set-cookie', cookies);
  }
  cors(res, req);
  res.writeHead(upstream.status);
  if (!upstream.body) {
    res.end();
    return;
  }
  for await (const chunk of upstream.body) res.write(chunk);
  res.end();
}

async function staticFile(req, res, pathname) {
  let decoded;
  try {
    decoded = decodeURIComponent(pathname);
  } catch {
    res.writeHead(400, { 'Content-Type': 'text/plain; charset=utf-8' });
    res.end('Bad Request\n');
    return;
  }
  let file = normalize(join(ROOT, decoded));
  // Refuse anything that resolves outside the site root.
  if (file !== ROOT && !file.startsWith(ROOT + sep)) {
    res.writeHead(404, { 'Content-Type': 'text/plain; charset=utf-8' });
    res.end('Not Found\n');
    return;
  }
  let info;
  try {
    info = await stat(file);
  } catch {
    res.writeHead(404, { 'Content-Type': 'text/plain; charset=utf-8' });
    res.end('Not Found\n');
    return;
  }
  if (info.isDirectory()) {
    file = join(file, 'index.html');
    try {
      info = await stat(file);
    } catch {
      res.writeHead(404, { 'Content-Type': 'text/plain; charset=utf-8' });
      res.end('Not Found\n');
      return;
    }
  }
  if (!info.isFile()) {
    res.writeHead(404, { 'Content-Type': 'text/plain; charset=utf-8' });
    res.end('Not Found\n');
    return;
  }
  res.writeHead(200, {
    'Content-Type': contentType(file),
    'Content-Length': info.size,
    'Cache-Control': cacheControl(file, pathname),
    'X-Content-Type-Options': 'nosniff',
  });
  if (req.method === 'HEAD') {
    res.end();
    return;
  }
  createReadStream(file)
    .on('error', () => {
      res.destroy();
    })
    .pipe(res);
}

const server = createServer((req, res) => {
  const { pathname } = new URL(req.url, 'http://localhost');
  if (pathname === '/healthz') {
    res.writeHead(200, { 'Content-Type': 'text/plain; charset=utf-8' });
    res.end('ok\n');
    return;
  }
  if (pathname === '/api') {
    res.writeHead(308, { Location: '/api/' });
    res.end();
    return;
  }
  if (pathname.startsWith('/api/') || pathname.startsWith('/medagen/')) {
    proxy(req, res).catch(error => {
      console.error(error);
      if (!res.headersSent) res.writeHead(500, { 'Content-Type': 'text/plain; charset=utf-8' });
      res.end('Internal Server Error\n');
    });
    return;
  }
  if (req.method !== 'GET' && req.method !== 'HEAD') {
    res.writeHead(405, { Allow: 'GET, HEAD' });
    res.end();
    return;
  }
  staticFile(req, res, pathname).catch(() => {
    if (!res.headersSent) res.writeHead(500, { 'Content-Type': 'text/plain; charset=utf-8' });
    res.end('Internal Server Error\n');
  });
});

server.on('error', error => {
  if (error.code === 'EADDRINUSE') {
    console.error(`port ${PORT} is already in use; pass --port <port> to choose another.`);
  } else {
    console.error(error.message);
  }
  process.exitCode = 1;
});

if (!(await stat(join(ROOT, 'index.html')).catch(() => null))) {
  console.warn(`warning: ${join(ROOT, 'index.html')} is missing. Build the site first: cd apps/photocraft-web && trunk build --release`);
}

server.listen(PORT, HOST, () => {
  console.log(`Image Editor dev server: http://${HOST}:${PORT}/  (root ${ROOT})`);
  if (PLATFORM) {
    console.log(`/api/ and /medagen/ proxy to the local platform at ${PLATFORM}; env is ignored.`);
  } else {
    console.log(`/api/ and /medagen/ proxy to ${BACKENDS[DEFAULT_ENV]} by default; ?env=dev|sit|uat|prd (or the X-Platform-Env header) selects another backend.`);
  }
});

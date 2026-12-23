# Hosting Image Editor for the web

`packaging/web/package.sh` builds `image-editor-web-<version>.zip`. The archive holds a static
site in `image-editor-web-<version>/`; there is no server-side application. Upload the folder's
contents to any static web host.

| File | Purpose |
|---|---|
| `index.html` | The editor page. All asset URLs are relative. |
| `image-editor-web-boot-<hash>.js`, `image-editor-web-boot-<hash>_bg.wasm` | The small loader that downloads and starts the editor. |
| `app/image-editor-web-<hash>.part-*` | The editor WebAssembly, gzipped and split into parts of at most 20 MiB. |
| `app/parts.txt` | The ordered part list. |
| `app/image-editor-web.js` | The generated WebAssembly JavaScript loader. |
| `_headers`, `.htaccess` | Example cache and content-type rules. |
| `fonts/` (optional) | Additional fonts and their licences. |

Keep the licence, notice, attribution and bundled third-party licence files with the deployed
site. They are part of the distribution.

## Docker

From the source root, with Docker installed:

```sh
docker build --load -t image-editor-web:local .
docker run -d --name image-editor-web --restart unless-stopped \
  -p 8080:8080 image-editor-web:local
```

Open **http://localhost:8080/**. The multi-stage `Dockerfile` builds the Rust/WebAssembly app
with Trunk and HEIF support, then serves the static files with NGINX on port 8080. It includes a
`/healthz` endpoint and a Docker health check. No Node.js, database, GPU passthrough or document
volume is required on the host.

The first build downloads the Rust toolchain dependencies and Trunk's WebAssembly tools and can
take several minutes. `RUST_VERSION`, `TRUNK_VERSION` and `NGINX_VERSION` can be overridden with
`--build-arg`. Thin LTO and one Cargo build job are the defaults to reduce peak memory. Use
`--build-arg CARGO_BUILD_JOBS=4` on a larger builder, or
`--build-arg CARGO_PROFILE_WASM_RELEASE_LTO=fat` for the release package's optimization setting.
A compiler killed with `SIGKILL` or `cannot allocate memory` needs more memory or swap.

For a public deployment, terminate HTTPS at your hosting platform or a reverse proxy. HTTPS
enables WebGPU and browser clipboard APIs. If the proxy is on the same host, bind only loopback
(`-p 127.0.0.1:8080:8080`). To host below a URL prefix, redirect the prefix without its trailing
slash and strip the prefix when proxying. Relative asset URLs need no rebuild:

```nginx
location = /image-editor { return 301 /image-editor/; }
location /image-editor/ {
    proxy_pass http://127.0.0.1:8080/;
}
```

## API reverse proxy

The included NGINX configuration also reverse-proxies `/api/` to a backend chosen from the
`X-Platform-Env` header of the request (the `env` query parameter is the legacy selector):

| Header field `X-Platform-Env` | Backend host |
|---|---|
| `dev` (or unset/unknown) | `https://mediagen-dev2.aiaazure.biz` |
| `sit` | `https://mediagen-sit2.aiaazure.biz` |
| `uat` | `https://mediagen-uat.aiaazure.biz` |
| `prd` | `https://mediagen.aiaazure.biz` |

The web app reads the `env` field from its own URL (for example the page opened as
`/?env=dev`) and carries it on every API call as the `X-Platform-Env` header, e.g.
`fetch('/api/users', {headers: {'X-Platform-Env': 'dev'}})`, so the call itself is a bare path.
It sends the page's `access_token` as `Authorization: Bearer …`, reading `?access_token=...`
from its URL first and otherwise falling back to the host platform's `localStorage`
(`accessToken`, `access_token`, `Authorization`, or nested auth/user state) on the same origin.
NGINX then proxies `/api/users` to `https://mediagen-dev2.aiaazure.biz/api/users` with the proper
`Host` header, SNI and CORS headers for any origin. Missing, empty or unknown values select the
`prd` backend. POST bodies, other methods, statuses and headers pass through unchanged; the
proxy only terminates TLS on the browser side, so cookies and auth headers sent by the backend
stay intact.

A request to `/api` without the trailing slash is redirected (308) to `/api/`.

`/medagen/` is proxied the same way to the same backend: it is the platform's path for generated
images, which File ▸ Import ▸ From DaVinci shows and imports. The browser asks for it on this
site's origin (the media host the platform names sends no CORS headers, so a fetch of that URL
could not read it), so NGINX forwards `/medagen/…` to `https://<backend>/medagen/…` with the
`Host` header of the selected backend.

## Browser storage and files

Editing and image processing run on the visitor's device. Open uses the browser file picker;
Save and Export download files. Preferences and presets use browser localStorage and IndexedDB.
There is no server-side document storage or web autosave/crash recovery, so save work before
closing or reloading the page. A browser with WebGPU or WebGL2 is required.

- `?webgl` forces the WebGL2 backend.
- `?cpu` forces the slower CPU canvas path.

Verify a deployment by opening an image and exporting it.

## Required server settings

- Serve `.wasm` as `application/wasm` and `.js` as `text/javascript`.
- Serve `app/*.part-*` byte for byte, normally as `application/octet-stream`, without a
  `Content-Encoding` header. The page inflates these parts itself.
- Return a real 404 for missing assets rather than a single-page-app HTML fallback.
- Enable gzip or Brotli for `.wasm`, `.js` and `.html` when the files are not precompressed.
- Cache hashed assets and parts with `Cache-Control: public, max-age=31536000, immutable`.
- Revalidate `index.html`, `app/image-editor-web.js`, `app/parts.txt` and `fonts/manifest.txt`
  with `Cache-Control: no-cache`.
- Do not add cross-origin isolation headers solely for this app; it does not use
  `SharedArrayBuffer`. If your site requires COEP, also allow the app's resources through CORP.

The included `_headers` and `.htaccess` implement the cache rules for hosts that support those
formats. For a custom NGINX location:

```nginx
location /image-editor/ {
    types { application/wasm wasm; text/javascript js; text/html html; }
    gzip on;
    gzip_types application/wasm text/javascript text/html;
    location ~* (index\.html|app/image-editor-web\.js|app/parts\.txt)$ {
        add_header Cache-Control "no-cache";
    }
    location ~* (\.(wasm|js)|\.part-[a-z]+)$ {
        add_header Cache-Control "public, max-age=31536000, immutable";
    }
}
```

For a local check without nginx, run `node service.mjs` in the repository root after the build: it
serves `dist/web` on http://127.0.0.1:8080/, answers `/healthz`, and reverse-proxies `/api/` and
`/medagen/` the way the NGINX configuration does, so a page opened with `?env=dev` works end to
end. `--platform http://127.0.0.1:<port>` sends both paths to a platform running on this machine
(the development setup, where the platform also serves this app in an iframe), ignoring `env`.
`--port`, `--host` and `--root` (or `PORT`, `HOST`, `ROOT`) change the other defaults. A plain
static server (`python3 -m http.server 8765` inside the built site directory) is enough when only
the editor is needed; the page's platform API calls fail without `/api/`.

## Additional fonts

Put `.ttf`, `.otf` or `.ttc` files under `fonts/` and list them in `fonts/manifest.txt`, one per
line. Fields are separated by ` | `; only the first three are needed by the browser app:

```text
# family | style | file relative to the site root
Example Sans | Regular | fonts/example-sans/ExampleSans-Regular.ttf
Example Sans | Italic | fonts/example-sans/ExampleSans-Italic.ttf
```

The family must match the font's own family name. Paths cannot leave the site directory. Ship
every font's licence next to it and use content-hashed names for long-lived font caching. Fonts
listed in the manifest are fetched and registered when the page loads, so a font package copied
into a deployed `fonts/` folder and listed in `fonts/manifest.txt` is installed on the next page
load without picking it first. If a Content Security Policy is present, allow these requests in
`connect-src`.

When packaging, `PHOTOCRAFT_WEB_FONTS_DIR=<folder>` copies that folder's `fonts/manifest.txt`,
all listed fonts and their licence files into the archive.

## Embedding

```html
<iframe
  src="https://example.com/image-editor/"
  title="Image Editor image editor"
  style="width: 100%; height: 720px; border: 0;"
  allow="fullscreen; clipboard-read; clipboard-write"
  allowfullscreen>
</iframe>
```

Size the iframe, not the canvas. Sandboxed iframes need at least
`sandbox="allow-scripts allow-same-origin allow-downloads allow-popups"`; without
`allow-downloads`, Save and Export are blocked. Do not send `X-Frame-Options: DENY` or a
`frame-ancestors` policy that excludes the embedding page.

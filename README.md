# Image Editor

<p align="center">
  <img src="assets/app-icon/image-editor-128.png" width="128" height="128" alt="Image Editor icon">
</p>

Image Editor is a browser-based raster image editor written in Rust and compiled to WebAssembly. Image processing runs on the visitor's device; no server-side document store is required.

## Features

- Layers, groups, masks, adjustment layers and layer styles.
- Brushes, selections, transformations, filters, type and vector shapes.
- PSD and common raster image import, with PNG, JPEG, WebP, PDF and other export formats.
- Browser preferences and preset storage.
- A shared command engine for desktop, browser, CLI and automation frontends.

This is an early-stage editor, not a guarantee of complete compatibility with every document or third-party workflow. Test your files and keep originals before using it for production work.

## Run with Docker

From the source root, with Docker installed:

```sh
docker build --load -t image-editor-web:local .
docker run -d --name image-editor-web --restart unless-stopped \
  -p 8080:8080 image-editor-web:local
```

Open **http://localhost:8080/**. The container builds the browser application and serves it as a static site with NGINX. No database, GPU passthrough or document volume is required.

For a public service, terminate HTTPS at the hosting platform or a reverse proxy. If the proxy is on the same host, bind only loopback with `-p 127.0.0.1:8080:8080`.

## Build a static site

Install a current stable Rust toolchain, the `wasm32-unknown-unknown` target and Trunk 0.21.14. Then run:

```sh
packaging/web/package.sh
```

The script writes `dist/release/image-editor-web-<version>.zip`. The archive contains a complete static site, including the small bootstrap loader and the application WebAssembly split into compressed parts. Upload the folder's contents to a static web host; no application server is needed.

See [web hosting instructions](packaging/web/README.md) for MIME types, caching, sub-path hosting, iframe embedding, optional fonts and browser storage limitations.

To check the unpacked app locally before packaging:

```sh
cd apps/photocraft-web
trunk build --release
cd ../..
node service.mjs
```

Open **http://localhost:8080/**, then open an image and export it to verify the deployment.
`service.mjs` needs only Node 18 or newer: it serves `dist/web` and reverse-proxies `/api/` and
`/medagen/` the way the NGINX configuration does, so no local nginx is needed. The page reads
`?env=dev|sit|uat|prd` and `?access_token=...` from its own URL, falling back to the host
platform's `localStorage` for `access_token`; the app carries `?env` on every API call as the
`X-Platform-Env` header, which picks the API backend (prd when missing or unknown).
When the platform itself runs on this machine and shows this app in an iframe, add
`--platform http://127.0.0.1:<port>`: both paths then go to that platform whatever `env` says.
Without the API, `python3 -m http.server 8765 --directory dist/web` also serves the editor.

## Browser requirements and storage

Use a modern browser with WebGPU or WebGL2. HTTPS enables browser capabilities such as WebGPU and clipboard integration. Add `?webgl` to force WebGL2, or `?cpu` for the slower CPU canvas path.

Files are opened through the browser picker and exported as downloads. Preferences and presets use localStorage and IndexedDB. There is no server-side document storage or web autosave/crash recovery; save work before closing or reloading the page.

* [ ]  Source layout

- `apps/photocraft-web`: browser frontend.
- `apps/photocraft-web-boot`: compressed-part bootstrap loader.
- `crates/`: document model, image processing, formats, engine and user interface.
- `apps/photocraft-cli`: command-line and automation frontend.
- `packaging/web/`: static-site packaging and hosting examples.

These internal package and directory names are retained for build and data compatibility; the distributed application uses the Image Editor name.

## Checks

```sh
cargo test -p photocraft-io
cargo test -p photocraft-engine-core
cargo clippy -p photocraft-ui-egui --all-targets -- -D warnings
cargo xtask layers
cargo xtask panel-commands
```

The browser application should additionally be exercised in a real browser with an actual image open, edit and export cycle.

## License and notices

Image Editor is distributed under the existing dual license: [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. The original copyright and license notices are retained as required.

Keep [NOTICE](NOTICE), [ATTRIBUTION.md](ATTRIBUTION.md), the license texts and bundled third-party license files with distributed copies. They contain the original copyright, asset provenance and dependency notices; the Image Editor branding does not replace or remove those legal notices.

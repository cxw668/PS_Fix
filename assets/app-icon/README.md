# Image Editor app icon

The Image Editor icon is an original three-layer mark on a rounded blue field. It represents stacked image layers without lettering or a third-party product symbol.

## Files

- `image-editor.svg`: scalable master, with a 128 × 128 view box.
- `image-editor-128.png`: 128 × 128 RGBA render used by the application window and interface.

The WebAssembly pages embed the SVG as their favicon, so the deployed site needs no separate icon request.

## Palette

| Colour | Hex | Used for |
|---|---|---|
| Blue | `#3d67d4` | rounded field |
| White | `#ffffff` | upper layer |
| Mint | `#91e2d2` | middle layer |
| Pale blue | `#d8e7ff` | lower layer |

The SVG uses slightly different blue values for its gradients. Preserve the transparent exterior and rounded corners when creating additional sizes.

## Licence

The distribution's licence and attribution requirements are in `LICENSE.txt` and the repository's licence and notice files.

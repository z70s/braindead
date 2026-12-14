# Braindead visual identity

![braindead — So your AI isn't.](../assets/astra/banner.svg)

The mark folds a single path into a **B**. The round node and the opening at the base keep the two folds distinct at small sizes.

## Files

| Asset | Use |
| --- | --- |
| [Logo SVG](../assets/astra/logo.svg) | Square, transparent mark with one path in a 128-unit viewBox. |
| [512 px PNG](../assets/astra/logo-512.png) | Avatars and launchers that need a transparent raster image. |
| [32 px PNG](../assets/astra/icon-32.png) and [64 px PNG](../assets/astra/icon-64.png) | Browser tabs and small icons at 1× and 2×. |
| [Banner SVG](../assets/astra/banner.svg) and [banner PNG](../assets/astra/banner.png) | README and release artwork. Both are 1600 × 500. |
| [Parcel Shop SVG](../assets/astra/parcel-impact.svg) and [2× PNG](../assets/astra/parcel-impact.png) | 840 × 348 diagram of the [example game](../examples/parcel-shop/). |
| [Agent workflow SVG](../assets/astra/agent-flow.svg) and [2× PNG](../assets/astra/agent-flow.png) | 840 × 354 diagram of local analysis, memory and optional test evidence. |

Keep the logo square and preserve the transparent margin. The SVG can be embedded directly in HTML. When it appears next to the product name, set `aria-hidden="true"` on the inline SVG to avoid repeating the name. For a standalone image, use `alt="Braindead"`.

The diagrams use outlined text. Include a text alternative when embedding them. In Parcel Shop, solid arrows point from a changed dependency to its consumers. Dashed arrows show the direction of the purchase request and the receipt notification. In the agent workflow, dashed arrows show optional input and the conditional hints inferred from recognized errors.

## Palette

| Color | Hex | Use |
| --- | --- | --- |
| Warm off-white | `#F5F4EE` | Light surfaces and text on cobalt |
| Ink | `#171A20` | Dark surfaces or body text on light surfaces |
| Cobalt | `#394BEB` | Primary mark on light surfaces and banner background |
| Acid lime | `#CAF36B` | Reversed mark on cobalt or ink and small highlights |

For dark surfaces, set the inline logo path’s `fill` to acid lime or warm off-white. Preserve `fill-rule="evenodd"` so the center remains open.

## Lettering

The lowercase wordmark uses Manrope ExtraBold with custom spacing and a round lime dot over the *i*. The supporting line uses Manrope SemiBold. Both lines are outlined. Use `braindead — So your AI isn't.` as the banner's alt text. Diagram labels use weights 600–800. No asset loads a font, stylesheet or script.

[Manrope](https://fonts.google.com/specimen/Manrope) is copyright 2019 The Manrope Project Authors and is released under the [SIL Open Font License 1.1](https://github.com/google/fonts/blob/main/ofl/manrope/OFL.txt). The artwork contains no font files.

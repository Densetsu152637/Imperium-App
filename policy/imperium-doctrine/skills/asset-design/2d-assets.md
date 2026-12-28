# 2D assets

Role: shared. Lane: core. Load when: authoring or exporting an original 2D visual asset.

## Design the image

- Define the focal subject, any secondary marks or text, and what space must stay open for crop, neighbors or negative space. Work from a few contrasting thumbnail shapes. At the smallest display size, check the focal path in grayscale and place the composition against the actual background or print substrate. Widen a disappearing gap or simplify competing shapes before refining details.
- Use vector paths for scalable contours, repeatable shapes and editable marks. Use raster layers where the texture, painting or photographic treatment depends on pixels. A hybrid source can retain both if the recipient's native format supports them. Establish the artboard ratio and safe area first. For raster or print, set pixel dimensions from physical/display size and requested density before painting.
- Keep editable text, masks, foreground and background controls grouped by purpose. Check type at the final size and package fonts or linked assets only if redistribution is permitted. If fonts are unavailable to the recipient, agree on an available font or create a separate outlined rendition when the brief permits it. Preserve editable text in the source.

## Export for the destination

- Confirm the consumer's color profile and transparency expectations. For screen assets, check that profile conversion preserves the intended color and that alpha blends on light and dark backgrounds. For print, agree on the requested profile, trim, bleed and safe area. Use the printer's proof settings to check colors and crop. A screen preview alone gives no proof of the printed result.
- Export explicit artboards, density variants and formats. Keep required transparent margins when exporting a trimmed asset. Check strokes, shadows, masks and filters at the true export boundary. For vector exports, check what the target renderer does with fonts, blend effects and clipping.
- Reopen the saved layered source and test edits that matter, such as toggling a fill or moving a caption. Decode the delivered raster or render the vector in the intended consumer. Check dimensions, visible bounds, edge treatments and crop at delivery scale. Verify transparency by sampling pixels as well as compositing against both backgrounds. If the consumer uses premultiplied alpha, verify edge blending through that path. Reopen or proof each output whose format or export settings differ materially.

### Miniature case: trail-gate badge

Create a scalable badge with a dark arch and a three-part amber trail mark. Use a 24 × 24 artboard with separate arch and mark layers, keep the trail's gaps wide enough to read at 24 pixels, and deliver an editable master and a 96 × 96 transparent PNG. Disable any proof background before exporting.

If a stroke touches the canvas and its outer half disappears, move the path inward by the stroke's outward extent or enlarge the artboard only if the contract allows it. If corners export opaque, inspect the background layer and export settings, then regenerate the PNG. Reopen the source to toggle the mark, and decode the new PNG to check its dimensions, a transparent corner, full stroke bounds and legibility on light and dark ground.

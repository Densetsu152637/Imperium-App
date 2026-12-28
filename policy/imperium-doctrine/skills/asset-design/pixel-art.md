# Pixel art

Role: shared. Lane: core. Load when: authoring pixel art on a fixed native grid or exporting sprites from it.

## Design on the native grid

- Agree on canvas or tile size in pixels, palette and transparency requirements, and how the consumer displays the result. For an icon, one canvas and one native export may be the whole job. For a sequence or tile set, identify the frame or tile contract before drawing.
- Shape the silhouette in one solid color at 1×. Give small distinctive features whole pixels and enough separation to remain legible at that size. Add clustered regions of light and shade. Review single pixels and uneven stair steps for intent. Reserve the brightest or strongest contrast for the focal feature.
- Use a hard brush and snapped coordinates for deliberately hard edges. Work with the chosen palette and alpha levels. Check against the actual background before export. Use integer-multiple nearest-neighbor scaling for enlarged previews, and keep the original native dimensions for import. In a live consumer, also check its filtering and pixel alignment at the target view.

## Prepare frames or tiles when requested

- Keep a stable anchor such as a foot contact, grip or tile origin. Preview the sprite over a fixed marker through the cycle. If the atlas trims transparent pixels, record each untrimmed canvas and offset so the consumer places the same anchor on every frame. Check origin convention and any flips or rotations against the importer.
- Export frame order, duration, slice rectangles and pivot information in the consumer's expected form. Account for padding in the slice coordinates. Choose padding or edge extrusion based on the consumer's sampling and mip behavior. Repeat adjacent tiles or sample sprites beside their neighbors to catch seams and bleed. Step through the first and last frame and observe the loop boundary at playback speed.
- Reopen output at 1×. Check width, height, actual palette and alpha, and compare each used slice with its native frame. A scaled preview of a 16 × 16 canvas at 3× must be 48 × 48 with each source pixel repeated in a uniform 3 × 3 block. If the consumer gives soft edges or uneven blocks, check scaling, filtering and fractional placement separately.

### Miniature case: 16 × 16 trail marker

Use four opaque colors and transparency. Block out a broad pennant and thin post, then make a one-pixel opening between the forked pennant tips obvious against the intended background. Save the native editable canvas and export a 16 × 16 PNG. If a requested 3× preview is 47 × 47 or contains extra shades at the tips, re-export from the native canvas at 48 × 48 with nearest-neighbor sampling. Decode both and check the exact pixel blocks and transparent corners.

If the same brief calls for two flag poses, keep the post's base on the same pixel in both native frames. A two-column sheet with one transparent pixel of padding on every side of each frame is 36 × 18. With a top-left origin, the 16 × 16 content slices start at (1, 1) and (19, 1). Import using those slices, set the specified frame durations, and play over a stationary marker. If the second post shifts despite a stable native anchor, compare the second imported rectangle and pivot with the manifest and fix the measured offset before replaying the loop.

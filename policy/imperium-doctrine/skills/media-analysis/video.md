# Agent Instructions: Video Digestion Workflow

Role: shared. Lane: core. Load when: the task inspects moving-image content or reviews a supplied video edit or caption manifest or a supplied video timebase record.

## Scope and modality dispatch

Use this workflow for moving-image content, temporal events, or synchronized visual/audio digestion. It owns temporal coverage and synthesis; [vision](vision.md) and [audio](audio.md) own their methods and scoped ceilings. For supplied footage in an existing editor, use the timeline and rendition checks below when planning an authorized edit or checking an export. For review from supplied records, check timeline arithmetic and any documented permissions or edit intent. Leave decoding, rendition, capture and playback criteria unverified until directly observed.

Assigned inspectors use the [inspector profile](../../profiles/AGENTS.inspector.md).

- Dispatch frame/sequence inspection under vision's ceiling and recording inspection under audio's. A combined inspection needs both capabilities and obeys the stricter cap, or is split.
- Media extraction, orchestration, and synthesis from text-only findings keep the general ceiling; transcripts, captions, or frame descriptions do not qualify for a modality exception or establish direct media coverage.

### Preflight for visual-only inspection

When the criteria and deliverable concern only frames, inventory all streams in the exact rendition with an independent, authorized parser. Use an immutable revision, record a content hash for external or mutable exports, and retain the successful inventory. A silent or muted audio track counts as present. Require a complete inventory with zero audio streams before waiving audio.

When running `inspect-media`, attach `visualOnly: { revision, audioStreamCount: 0, probe }` to the single matching video in `artifacts`. Use the inspection revision and identify the parser and retained inventory in `probe`. For manual inspection, record the same evidence before inspecting the actual frames within the requested ranges. If the deliverable requests spoken lines from a confirmed trackless rendition, report that no source audio is available to transcribe.

## Inputs and coverage plan

- Supply source paths/references and revisions, requested deliverable, duration, relevant tracks, known synchronization offsets, acceptance criteria, and temporal questions. Distinguish content summary, event detection, motion review, and playback verification.
- Verify decoding/playback support, timestamps, resolution, duration, and input limits. Preserve the source; record extracted frame/clip/audio ranges and transformations mapped to the original timeline, including variable frame timing.
- Use broad sampling for orientation, then continuous playback or sufficiently detailed sequences around consequential transitions. Sparse stills cannot establish absence of brief events or continuity of motion.
- Split by time range or evaluation dimension, overlapping intervals where events or speech span boundaries; retain inspected ranges, gaps, and resolution/time limitations per modality.

For supplied time-coded rig records, [Check supplied Blender motion evidence](blender-motion.md#check-supplied-blender-motion-evidence).

### Prepare the editable timeline

When a supplied video timebase comes with time-coded Blender rig or animation samples, [check the supplied Blender motion evidence](blender-motion.md#check-supplied-blender-motion-evidence). Keep playback unverified until observed.

For a standalone timebase record, identify the clock and its scale, timestamp origin and interval convention. Convert the supplied interval to elapsed time with those inputs. If the origin or mapping is missing, keep any placement on another clock unverified.

A record gives an output clock with a timebase of 1/90000 s per tick, an origin of 9000 ticks and timestamp range [9000, 27000) ticks. This maps to [0, 200) ms relative to that origin. Without the origin, the span is still 200 ms and its placement stays unverified. The record contains only clock metadata.

1. Record the source asset ID and revision, declared duration, available tracks and the approval reference for the intended use and audience in the existing edit manifest. For a collection, index approved clips by ID and available source range, then match each retrieved range to the indexed asset before placement. Hold an asset whose permission is missing or does not cover the requested use, and resolve it with the owner before including it.
2. Record the sequence frame rate or timebase and the source units. For instance, use presentation timestamps for variable-rate sources and a rational frame rate for a constant-rate Remotion composition. List the source in/out, timeline in/out, speed or retime mapping, track, crop or reframing and overlays for each edit. State the origin and end-point convention. Compare each source range against its available bounds and its retimed duration against the timeline slot. Mark gaps or overlaps as intentional only when the edit calls for them.
3. Retain original cue times and timescale when importing supplied subtitles, such as milliseconds in SRT. Apply the relevant cut, speed change and offset to both ends of each cue, and split cues crossing edit boundaries where needed. Keep captions editable and record how cue timestamps resolve to output frames.
4. If matching a style, measure timestamped reference shots for shot lengths, framing, representative color and light, overlays and transitions. Record recurring motifs and cadence with representative time ranges. Keep measured observations separate from preferences. For an existing Manim explainer, check that each storyboard beat reveals a readable step and keeps the source graph relationships, then retain the editable scene alongside its render.
5. Before applying a batch edit, confirm the selected timeline and preserve a recoverable project revision. Validate overlay bounds and asset identities against that timeline. If the batch stops after a possible partial write, restore the saved revision and reopen it to check the original ranges and tracks. If recovery cannot be verified, mark the timeline unresolved and hold its export.

### Check capture coverage

- For a capture already authorized, confirm the exact surface and tracks before start. Use the existing controls to record the actual start, stop and any disconnect or resume, then check completion and match the resulting artifact to the expected surface and tracks.
- For an authorized UI demo, rehearse the verified journey and record the expected timed actions and resulting states. Compare the saved recording with those transitions. Keep the actual journey verdict in [browser verification](../browser-verification/SKILL.md#journey-verification).
- For each segment and required track, record the confirmed source identity, observed artifact timestamp range, expected session interval and shared event or clock mapping that relates them. Check the mapping at both boundaries and account for drift or rebasing if present. Build observed session coverage from the mapped ranges, then compare it with the expected coverage. Leave affected intervals unverified when the clock mapping, required track or resumed source cannot be confirmed. Recheck through an authorized source if available.

If a recorder rebases output after a disconnect, use the segment's clock mapping. In this metadata example the required screen and audio tracks have the same listed bounds, each checked separately.

| Segment | Confirmed source | Artifact seconds | Session seconds |
| --- | --- | --- | --- |
| Start | Feed A | [0, 8) | [0, 8) |
| Resume | Feed A | [8, 17) | [11, 20) |

The start has zero offset and the resume has a +3 s offset. On the session clock, [8, 11) s remains unverified despite contiguous artifact timestamps. If Resume is Feed B, or its identity is unknown, [11, 20) s also remains unverified for Feed A even with the same track names.

## Inspect and synthesize

1. Inspect the actual visual sequences under the vision workflow. Inspect sound under the audio workflow when required, and report unavailable audio capability as unable for dependent checks. Preserve evidence and uncertainty for each required modality (unreadable text, unheard passages, occlusion, events between samples).
2. Align findings on the source timeline using observed timestamps and known offsets. Verify any consequential claim linking speech, sound, and visible action; temporal proximity alone does not establish causation or speaker identity.
3. Reconcile cross-segment events and duplicated material. Produce the requested digest with timestamped events, key points, and decisions/actions, preserving conflicting evidence.
4. For video quality or playback acceptance, inspect motion, transitions, synchronization, seeking, and playback behavior. Use measurements for exact timing/frame-rate claims; extracted frames or an offline recording cannot establish live application behavior. Load [browser verification](../browser-verification/SKILL.md) when an interactive application is involved.

## Findings and recheck

- Return a verdict per source/range/criterion with timestamps, artifact revision, inspected coverage by modality, evidence, and correction. Label sampled coverage; do not claim full-event coverage from a transcript or a few stills.
- Route repairs through root and recheck stable changed clips, affected boundaries/synchronization, and dependent digest conclusions under [shared validation](../../guides/validation.md#shared-validation-rules).
- Use vision's repair allowance for visual defects and audio's for audio defects; other recovery uses [coordination](../recovery/stalls.md#stalls-and-recovery). A retry addressing the same audiovisual failure counts against both allowances; switching modalities does not reset its count.
- Report inaccessible tracks or inadequate temporal coverage and complete unaffected checks. Leave dependent claims unverified when either required modality or time range is missing.

### Verify the editable export and rendition

1. Reopen the native project or supported interchange export. Check that the clips relink to the intended asset identity and revision. Compare the reopened source and timeline ranges, relative order, track assignments, retimes, framing, editable captions and overlays with the edit manifest. Check each overlay's asset, track and time range. Mark editable export failed if relinking substitutes a source or the export drops, changes or flattens a required edit. Correct it and reopen it again, or record the format limitation and hold editable handoff.
2. Compare the rendered duration, dimensions and relevant tracks with the delivery packet. Inspect rendered boundary frames at cuts and on both sides of cue starts and ends. Check the intended viewport for clipping and compare the grade, framing and cadence with the agreed reference measurements. Use the [vision workflow](vision.md#visual-inputs) for visual evidence and record each observation against the exact rendition.
3. In the intended client, record manifest availability, start of playback and successful seeking separately. Seek across a cut or caption boundary and confirm the expected position, content and continued playback. Compare the audience context and expiry observed within scope with the approval record. Mark either check unverified when the session provides insufficient evidence. If the manifest opens while the intended player is inaccessible, leave playback and seeking unverified. For a packet with multiple renditions, record each proposed format, audience and source-backed takeaway with the associated export.

### Example timeline review

This manifest-only example uses a zero-based sequence at 25 fps, 1920 × 1080, 75 frames (3 s). Ranges include the start and exclude the end. The review approval lists revisions A2 and B4. Gate has 150 source frames and Path has 100.

| Clip | Asset revision | Source rate | Source frames | Speed | Timeline frames |
| --- | --- | --- | --- | --- | --- |
| Gate | A2 | 50 fps | [50, 150) | 1× | [0, 50) |
| Path | B4 | 25 fps | [20, 70) | 2× | [50, 75) |

At 2× speed, the Path source cue [1000, 1800) ms maps to [2100, 2500) ms in the sequence. With a cue active on frames whose start time is within that range, it occupies frames [53, 63). Look for 52 clear, 53 visible, 62 visible and 63 clear in the render. A cue still visible at 63 fails the boundary check. For a second cue at [992, 1792) ms, the sequence interval is [2096, 2496) ms and the same frames [53, 63) are active. Rounding each boundary to the nearest frame would instead select [52, 62). Render and playback remain unverified until inspected.

Gate ending at frame 151 exceeds its source bounds by one frame. Starting Path at 51 leaves frame 50 empty and starting at 49 overlaps Gate at frame 49. Check the cut at frames 49 and 50, then compare the actual source revision and bounds after relinking. Substitute Path revision B5 while keeping its ranges the same. B5 is absent from the approval, so hold it before editing.

For the editable export check, compare the planned and reopened fields in the records below. Crop is expressed as normalized `(x, y, width, height)` of the source frame.

| Record | Path track | Path crop | Label overlay (asset, track, frames) |
| --- | --- | --- | --- |
| Edit manifest | V1 | (0.1, 0, 0.8, 1) | L1, V2, [55, 65) |
| Matching reopen | V1 | (0.1, 0, 0.8, 1) | L1, V2, [55, 65) |
| Changed reopen | V3 | (0.1, 0, 0.8, 1) | L1, V2, [56, 66) |
| Dropped overlay | V1 | (0.1, 0, 0.8, 1) | absent |

The matching record passes these field comparisons. The changed record fails on Path's track and the overlay's one-frame shift; the dropped overlay fails even if the rendition already contains it. These records illustrate the comparisons. An actual editable export verdict needs a reopened artifact.

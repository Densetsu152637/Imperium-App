---
name: asset-design
description: "Use when creating original 3D models, 2D art, pixel art and sprites, animation, edited video, voiceover or sound assets."
---

# Asset design

Role: shared. Lane: core. Load when: designing, creating, revising or exporting original visual, motion or sound assets.

Load each guide that matches a requested deliverable.

- [3D models](3d-models.md) for static, articulated or printable geometry.
- [2D assets](2d-assets.md) for vector and raster illustrations, marks and other layered artwork.
- [Pixel art](pixel-art.md) for native-grid icons, sprites and sprite sheets.
- [Animation, video and sound](motion-and-sound.md) for motion, edited video, spoken audio and sound assets.

Creation can start from a brief or use a supplied reference. For an explicit request to inspect a reference or perform visual QA on an actual rendition, use [media analysis](../media-analysis/SKILL.md) for the observation and return to the asset guide for creative changes. Inspection alone uses media analysis. An asset for a screen can use this skill without changing the interface. Use [UI design](../coding/ui-design.md) when the work changes the interface itself.

## Brief and iteration

1. Establish what the asset must communicate or do, where it will appear, its smallest intended viewing size or physical scale, and hard constraints from the consumer. Identify the native editor, accepted import or print format, and any supplied references and rights relevant to use, editing and redistribution. Reuse project conventions and answer routine gaps with reversible assumptions. Resolve ambiguities that would change the asset or make it unusable.
2. Name the requested deliverables before choosing tools. A concept or render communicates appearance. Editable source preserves the controls needed for revisions. An importable export has to meet the consumer's format and behavior. Use the project-native authoring workflow when available and build only the deliverables the brief calls for.
3. Block out the silhouette and major value groups first. Judge them under the intended view, crop or background, at the smallest target size. Fix proportion, spacing or contrast before adding detail. For a set, compare the pieces at a shared scale and check that each has a distinct reading.
4. Keep supplied originals intact. Save editable work separately with meaningful names. Embed permitted dependencies or include them with relative paths in the source package. Record any dependencies the recipient must supply. Export from the saved revision and name the deliverables so the recipient can identify their roles.

## Check the handoff

- Open the editable source where appropriate and test the controls the recipient will need, such as a layer toggle or a joint pose. Reopen the actual export in the intended consumer or an explicitly named substitute. Check both what the format contains and how the asset looks or behaves at its target size. Verify geometry, layers and atlas layout in the actual files when they are deliverables.
- For linked files, open a relocated copy with the author-only asset paths inaccessible. If a reference fails, name the missing file or path, fix the link or package, and reopen a fresh copy. For a planned missing-reference test, omit one relative dependency from a disposable copy and make sure the check detects that failure. Keep the delivery copy intact.
- When delivering an interactive preview, exercise each control that changes the artwork. After changing and restoring a layer, frame or other state, check that the visible output, state labels and accessible descriptions agree. Check that separate static renditions still show the intended fixed state.
- Hand back links or paths for the source and export as requested, along with the revision checked, the consumer and the result. State which visual or native checks remain unverified. If a native editor or exporter is unavailable, complete useful authorized work such as an editable portable draft or a measured specification, identify what it can support, and give the exact remaining authoring, export or import step.

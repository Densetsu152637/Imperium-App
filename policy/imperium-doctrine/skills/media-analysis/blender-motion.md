# Check supplied Blender motion evidence

Role: shared. Lane: core. Load when: a moving-image or video timebase review includes supplied time-coded Blender rig or animation records.

Use this check when a moving-image or supplied video timebase review includes time-coded Blender rig or animation records. Start with the exact scene and export revisions, exporter and schema version, frame clock and origin, evaluated pose source, and the reviewed frame range. For retargeted motion, also identify the target rig, source-to-target bone map, rest-pose correction, root motion, unit scale, axes and handedness. Stop interpretation of an unsupported schema until the exporter or its owner provides the missing definitions.

1. Locate the landmark and its parent rig in each record. Confirm what space each transform occupies. If sampling in an authorized Blender scene, set the requested frame and subframe with `scene.frame_set()` and read the evaluated armature and pose bone from the dependency graph. In Blender terms `armature.matrix_world @ pose_bone.matrix` maps bone-local points into scene world space when both matrices are evaluated at the same sample. Apply that transform to the agreed sole marker. Use the recorded axis and scale conversion on the resulting point before comparing it with the target. A local bone translation alone omits parent and armature motion.
2. Compare matching source and target timeline positions. For a retarget, start with a known pose and check the mapped root and contact bone after rest-pose and axis conversion. If the pose is mirrored, offset or scaled, isolate the mapping, rest correction and world transform before diagnosing animation. Record the action or strip and whether constraints and blending are represented. When the evidence gives keyframes but omits an evaluated blend, leave that interval unverified.
3. For each expected plant interval, use a fixed sole landmark and sample entry, planted motion and exit with the coverage needed for the requested claim. Record the contact surface, tolerance and sample spacing. Measure signed height along the surface normal and tangential displacement from contact onset in the surface frame. For a moving surface, transform each sample into that surface's frame before measuring. Report drift and penetration against agreed tolerances and name the affected frame. A missing surface pose, gap or unresolved rig mapping leaves dependent contact criteria unverified. Report sampled coverage and use the actual sequence for any required visual-motion verdict.

## Example planted-foot records

This synthetic record uses schema 1 and Blender Z-up world coordinates in meters. The target is right-handed and Y-up, with the mapping `(x, y, z) -> (x, z, -y)`. Both records use matching frame indices at 24 fps and the target surface is the plane Y = 0. The reference is the observed contact onset in this example. Test both absolute height and tangential distance from that reference against 0.01 m.

| Sample | Converted marker input (Blender world) | Target marker | Height | Drift |
| ------ | -------------------------------------- | ------------- | ------ | ----- |
| Frame 40 reference | [1, -0.25, 0] | [1, 0, 0.25] | pass | pass |
| Frame 41 stable | [1.003, -0.254, 0.002] | [1.003, 0.002, 0.254] | pass | pass |
| Frame 41 sliding | [1.04, -0.25, 0] | [1.04, 0, 0.25] | pass | fail |
| Frame 41 penetration | [1, -0.25, -0.02] | [1, -0.02, 0.25] | fail | pass |
| Frame 41 unevaluated blend | [1.003, -0.254, 0.002] | missing | unverified | unverified |

The frame 41 rows are independent alternatives. Sliding moves 0.04 m along the surface even though the marker stays on it. Penetration goes 0.02 m below the plane without sliding. In the unevaluated case, a source keyframe alone does not establish the target pose. The records do not establish playback or contact between samples.

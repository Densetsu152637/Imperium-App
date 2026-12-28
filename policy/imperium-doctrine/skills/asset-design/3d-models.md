# 3D models

Role: shared. Lane: core. Load when: authoring or exporting original 3D geometry.

## Block out for the consumer

- Get a reference dimension and map it to the working unit. Record expected size, forward and up axes, and where the model should attach, rotate or stand. Confirm the intended camera and distance or, for print, physical size and the printer or slicer limits. Put a scale reference beside the blockout and exclude it from the final export.
- Work in simple masses. Make the front and side silhouettes recognizable and balance the forms from the intended viewing angles. Spend triangles on contours, joints and highlights visible at that distance. Use texture for surface marks that contribute little to the outline. Test a bevel under simple lighting before repeating it across the model.
- Choose the right geometry for the job. Use stable topology and sensible triangulation for a static shaded mesh. Give deforming joints enough loops to bend and rigid pieces clean behavior around their pivots. Use a closed solid with viable wall thickness and feature size for print when the job calls for it.

## Prepare editable source and export

- Name objects and materials by purpose. Check face orientation, shading, unintended holes and duplicate or degenerate faces. Inspect triangulation on thin or curved surfaces. Apply or bake transforms only as the exporter and consumer require. Check the result for reversed winding from mirroring, double conversion of units, and changes to pivots, modifiers or rig bindings.
- For textured meshes, plan UV islands around visible seams and allocate texels where detail matters. Check distortion with a checker texture, intentional UV overlaps, and island padding at the smallest used mip level. Bake unsupported procedural materials into the maps the target accepts. Check texture paths and interpretation, including color versus data maps and normal orientation if used. Compare material slots, texture sizes and draw or file budgets against the actual consumer import.
- For articulated work, inspect the rest and bind pose, joint hierarchy, weights and influence limits required by the importer. Pose each relevant joint near its working limits. Look for rigid pieces that drift, seams that open and flexible pieces that pinch under deformation. Export a requested skeleton with the mesh and repeat a representative pose after import.
- For print, check the delivered mesh for manifold edges, watertightness, correct normals, self-intersections and separate shells that the slicer might interpret incorrectly. Confirm dimensional units and minimum thickness in the slicer. For a unitless export such as STL, document the intended unit and verify the adopted scale on import.

## Reopen and correct

In a clean scene, import the exported file and measure its bounds in consumer units. Align it with a forward marker and floor or attachment plane. Rotate around the agreed pivot, inspect shading and material assignment, and measure the shipped triangle count and any file-size limit against the brief. Repeat the articulation or slice checks that apply. Keep the source and export separate so a format conversion does not erase the editable mesh, material setup or rig.

### Miniature case: low-poly trail beacon

The brief calls for a static amber beacon with a 0.40 × 0.30 m footprint, a 0.60 m height, a pivot centered on the base, and a 600-triangle ceiling. Block out a tapered plinth and a broad hood with one asymmetric notch. At the intended distance, enlarge the notch if the front becomes ambiguous. Use a dark body material and a separate amber lens. If the engine needs a lit pattern through the lens, add an emissive map and preview it with the engine lighting.

Suppose the imported model is 60 m tall and the lens is untextured in the recipient's scene. Measure the 0.60 m height in the source, correct the unit conversion at the export boundary, and check the exported image reference against the package. For a glTF with a separate texture, include the image at its exported relative path. Relocate the package and verify the height, footprint, pivot, lens and triangle count in a fresh scene. Omit the lens image in a separate copy as a control and confirm the import check identifies the broken reference.

# Document production and review

Role: shared. Lane: core. Load when: producing or reviewing an editable presentation and PDF, verifying document conversion or fields, or placing or reviewing fields in a held signature draft.

## Presentation and PDF handoff

Start with the [presentation handoff prerequisites](writing.md#presentation-and-pdf-handoff).

1. Save the editable presentation in the requested native or portable format, such as PowerPoint PPTX, with slide order, editable objects, speaker notes and approved assets. Export the PDF from that saved revision. Record the source revision or digest and the identity of each output. If the source changes, export again and refresh both acceptance records.
2. Close the authoring session. From the intended recipient's clean consumer path, open the exact saved presentation and PDF. Use a supported local editor and PDF viewer for local files. Reopen an editable review copy, change a text object, save and reopen the copy, and confirm that the change survived along with its notes and assets. Keep the paired originals intact.
3. Check slide and page counts, order, text, assets, and overflow in the opened files. In the editable presentation, inspect speaker notes and the object reading order using the editor's order pane or accessible navigation. Check the requested order in the PDF with its tags or accessible reading path when applicable. For a portable HTML deck, open from the delivered directory with its approved bundled assets, test navigation keys in both directions, and check clipping and focus at each requested viewport. Inspect the actual renders under [visual inputs](../media-analysis/vision.md#visual-inputs).
4. Record the revision, consumer, slide or page, viewport or zoom, criterion, and evidence for each applicable check. Record why a criterion does not apply. Structural results can confirm counts, properties or links. Give the visual verdict from visible evidence. Lost notes block the editable handoff, even if the PDF opens correctly. A stale PDF blocks the paired handoff even if it looks correct. An unreadable current export must be regenerated and reopened. Leave unsupported or unavailable checks unverified.

For a rehearsal, use a two-slide deck with the unique note “Open with the sample” on slide 1, and a local approved diagram on slide 2. Change the slide 2 title in the review copy, reopen it, and verify the original title remains in the delivered source. These are illustrative records for the review. Actual acceptance requires opening and inspecting the saved files.

| Readback | Editable revision | Slide 1 note | PDF source revision | PDF open | Decision |
| --- | --- | --- | --- | --- | --- |
| Matching pair | r2 | Open with the sample | r2 | opened | Continue to slide and page checks |
| Lost note | r2 | absent | r2 | opened | Hold the editable handoff |
| Stale export | r2 | Open with the sample | r1 | opened | Export again from the saved editable revision |
| Corrupt export | r2 | Open with the sample | r2 | unreadable | Regenerate and reopen the PDF |

In a native rehearsal, embed the approved diagram in the saved deck. Inspect slide 2 and PDF page 2 at the intended scale with access to the authoring directory removed from the consumer path. Check the rendered asset against the reference and look for clipping or overlap at its edge and caption. Verify focus and object order using the intended consumer when supported. Keep the native loss-of-asset and clipped-layout cases separate from lost notes or file-open failures.

| Visible readback | Editable artifact | PDF artifact | Decision |
| --- | --- | --- | --- |
| Diagram and caption | complete and inside slide 2 | complete and inside page 2 | Accept the asset and layout checks |
| Missing diagram | complete and inside slide 2 | blank diagram region on page 2 | Repair the PDF export and check it again |
| Clipped caption | complete and inside slide 2 | caption cut at right edge on page 2 | Correct and reopen the export |

## Page and field verification

1. Open the supplied source through an authorized native consumer. For a shared document, resolve its canonical document ID, current revision, target section and related asset versions through the configured document connection. After a scoped edit, read back the changed region and its immediate context from that same canonical document. Hold an ambiguous target or a changed revision for reconciliation before editing.
2. Before converting or filling a document, map each required field to its source locator and literal value, its comparison value, and the target page and anchor. Normalize only for comparison, for example removing layout line breaks while retaining the original spelling, currency, date and units in the source record. For an additional schedule in a supplied template, inventory existing entries first. Reopen the new draft and compare those entries and the approved addition with the source before checking the signature blocks on the rendered pages.
3. Use the available supported viewer for the extracted text and the rendered page. Record page dimensions and orientation with each rectangle. Compare label, value and position against the map. A missing field or overflow fails the affected page. Repair the source or mapping, export again, and repeat the checks for the affected page and dependent pages. Keep an extract-only result distinct from visual inspection.
4. Compare OCR with the source image before relying on it. Preserve issuer names, dates, units and values in field-structured translation, and visibly label uncertain characters or values for review. In a requested bilingual review PDF, pair each approved source page with its translation in source order and reopen the resulting PDF to verify the pairs and uncertainty labels. Keep the output a review draft and follow [safety and referral](../everyday-tasks/safety-and-referral.md) for official use.
5. If authorized to redact, apply the supported removal operation before export. Reopen the final file and inspect both the rendered pages and every available content layer relevant to the requested removal. Search or extract the PDF text, including OCR text, and inspect applicable annotations, attachments or metadata in the native viewer. A hidden match fails even when the rendered area is blank. If a relevant layer cannot be inspected, leave removal unverified and hold the file.

For example, a synthetic four-page bilingual review should be S1, T1, S2, T2. The source page S2 has an unclear final digit in a quantity. The corresponding T2 field shows the legible characters and a visible review marker. An export that orders S1, S2, T1, T2 breaks pairing. An OCR-backed redacted page can look blank while its text extraction still includes the removed value. Record the layer and page where a failure appears and recheck the exported file after repair.

### Reconcile a corrected export

For a neutral two-page packing slip, use the approved source record PACK-01 r4. Page 1 has the crate code and a mass field. Page 2 repeats the mass in its summary. Both pages are 612 × 792 pt, unrotated. Rectangles are x, y, width and height from the top left in points. Use this illustrative reconciliation to run the check with a supported native editor and PDF viewer. Capture your own extraction and rendered measurements from both reopened exports.

| Required field | Source locator | Expected comparison value | Target | Expected box | First export readback | Corrected export readback |
| --- | --- | --- | --- | --- | --- | --- |
| Crate code | PACK-01 r4 / crate | A-7 | 1 / Crate | 72, 120, 72, 18 | absent | A-7 / 72, 120, 72, 18 |
| Gross mass | PACK-01 r4 / mass | 12 kg | 1 / Gross mass | 450, 120, 96, 18 | 12 kg / 552, 120, 96, 18 | 12 kg / 450, 120, 96, 18 |
| Summary mass | PACK-01 r4 / mass | 12 kg | 2 / Summary | 72, 150, 96, 18 | 12 kg / 72, 150, 96, 18 | 12 kg / 72, 150, 96, 18 |

The first export omits the crate code and extends the mass field to x = 648 pt, beyond the right edge. Restore the crate field from the canonical source and move the mass box inside its intended column. Save the repaired source, export it, close and reopen the PDF independently, then extract both pages and measure the changed boxes in the reopened render. Recheck page 2 because its summary uses the same source field. Acceptance requires that the restored crate code and both mass entries agree with the approved source and that each rendered box fits its target. Record both source and output revisions with the before and after evidence.

## Held signature drafts

1. Use an already supported draft editor. Before each placement, verify the selected workspace or destination, draft envelope ID, document or attachment ID, its revision or digest, and recipient ID. Prepare a field map with the field type, recipient, page, visible anchor and expected box. Measure on the rendered page in document coordinates with the origin, units, page size and rotation recorded. Convert screen measurements using the observed viewport and zoom.
2. Save as a held draft and reopen it by ID. Confirm it is still held. Before comparing any fields, reconcile the reopened destination, envelope ID, document or attachment ID, and its revision or digest with the expected record. Hold the draft on any mismatch or missing identity, even if all fields still match. Compare the saved field inventory and fresh rendered position to the map. Verify page, anchor, box, field type and assigned recipient independently. Inspect for missing, wrong-page, clipped or overlapping fields. A changed viewport invalidates the prior screen measurement. Repeat the measurement on the reopened view before accepting it. Repair only the identified draft and repeat readback before turning it over for review.
3. Report the envelope and document identities, recipient and field readback, render locators, and any unresolved discrepancies. Leave the envelope held. Any send is governed separately by [message approval](../everyday-tasks/messages.md).

For a synthetic two-page approval form, use the Review workspace, envelope E17, and document Approval-02 at revision r3 with A in the first signer block and B in the second. In this example, both pages are unrotated and measure 612 × 792 pt. Boxes use x, y, width and height in points from the top left of the page.

| Field | Page | Anchor | Recipient | Expected box |
| --- | --- | --- | --- | --- |
| A signature | 1 | Prepared by | A | 72, 648, 200, 32 |
| A date | 1 | Prepared date | A | 304, 648, 100, 32 |
| B signature | 2 | Reviewed by | B | 72, 648, 200, 32 |
| B date | 2 | Review date | B | 304, 648, 100, 32 |

| Reopen | Destination | Envelope | Document | Revision | Field readback | Decision |
| --- | --- | --- | --- | --- | --- | --- |
| Matching draft | Review workspace | E17 | Approval-02 | r3 | all four match | Accept the draft check |
| Changed document revision | Review workspace | E17 | Approval-02 | r4 | all four match | Hold for identity mismatch |
| Replaced attachment | Review workspace | E17 | Approval-03 | r3 | all four match | Hold for identity mismatch |
| Different destination | Other workspace | E17 | Approval-02 | r3 | all four match | Hold for identity mismatch |

A B date field assigned to A fails even if the box matches. A missing A date fails inventory. A B signature read back at 72, 770, 200, 32 extends below page 2 and fails rendering. An image from a changed viewport with no fresh measurement leaves placement unverified. Correct the field or refresh the evidence, then reopen the held draft again.

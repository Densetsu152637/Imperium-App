# Files: formats, workbooks and organising

Role: shared. Lane: core. Load when: choosing an editable or print format, checking a person's workbook or an export of it, or organising, renaming or copying a person's files.

Source files in a repository stay with `doctrine:coding`, and statistical claims about a dataset with [data analysis](../data-analysis/SKILL.md). Presentation and PDF pairs also follow [document production](../coding/document-production.md#presentation-and-pdf-handoff). The [shared floor](SKILL.md#shared-floor) applies.

## Choose the formats

1. Ask where the file goes next: who edits it, in which program, and how it is printed or submitted. A format the user or recipient names wins.
2. Keep one editable master in a format that editor opens natively. Export the sharing or print copy from the saved master, and export again after any later edit.
3. For print, set paper size, orientation and margins before layout. A print shop's stated size, bleed and colour requirements replace your defaults.
4. Check by opening the export itself, not the master. Fail it if the page size or page count differs from the plan, anything is clipped or sits outside the margins, a font is substituted, or a picture is blurred at printed size.

## Verify a workbook and its export

1. Before changing anything, record from the source the data row count, the column headings with their units and currency, and one control total for each numeric column that drives a result.
2. Keep identifiers, phone numbers and postcodes as text so leading zeros and long digits survive. Store dates and amounts as values, and confirm day and month order against a source date whose day is above 12.
3. Recompute each headline figure a second way from the source rows. On a copy, change one input and confirm that each dependent result moves as expected. A total that does not move points to a typed value or a range that stops short.
4. Reopen the export in its consumer. A CSV holds one sheet and no formulas, so export each needed sheet and keep the workbook as the master. Compare row count, headings, control totals, the first and last row, and one identifier, date and non-ASCII name. Pick an identifier with a leading zero where one exists, so the check can expose its loss.
5. Any mismatch fails the export: report the expected and actual value. Locate the fault by comparing the master, the raw exported text and the consumer's view, then repair the stage that is wrong: the master's values, the export settings (encoding, delimiter, date format) or the consumer's import settings (column typed as text, stated encoding). Export or import again and repeat the check. If the consumer cannot be set to import correctly, choose another format such as the native workbook. For example, a source of 40 rows totalling £1,250.00 and an export reading 39 rows fails even if the file opens.

## Organise files reversibly

1. List the files in scope with path and size, and record the count and a SHA-256 for each. State what is out of scope, such as hidden, linked or cloud-only files.
2. Write a map with one row per file, old path to new path. Check it before copying: no two rows share a destination when compared without letter case, no destination already exists, no name uses a character or length the destination refuses, and the row count equals the listed count. Any hit stops the run until the map changes.
3. Show the map and get the user's yes before acting, unless they already approved that exact change.
4. Copy rather than move, and never overwrite. Save the map beside the copies as the undo record, and as each row is done, record in it the source SHA-256 and the outcome: copied, skipped or failed. A destination that has appeared since the check is skipped and stops the run.
5. For each row marked copied, and no other file in the destination folder, compare the destination's SHA-256 with its original. Report listed, copied and verified counts. The result passes only when all three are equal and each difference is zero: 12 listed, 12 copied and 11 verified is a failure that names the twelfth file.
6. Keep the originals. Removing them needs the user's separate yes after the verified count, and goes to the recycle bin or archive unless they ask for permanent deletion. To undo before then, take only rows marked copied whose destination's current SHA-256 still equals the recorded one, move those copies to the recycle bin and recheck the original count. Report any changed copy instead of removing it.

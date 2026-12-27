# Durable record lookup

Role: shared. Lane: core. Load when: finding a decision or tracing its revisions in a supplied or already authorized record set.

Use a read-only source. Record the approved project, source or directory, snapshot or revision, and any page, row, or byte limit. Keep relative locators with the evidence. Follow file references only within the approved source boundary. Reading another project, querying live memory, or changing a record needs its own authorization.

## Find active records

1. Read the approved inventory or page listing. Filter by project and current status, then match the requested topic. Exclude superseded and stale records. Keep each hit's stable ID, revision, locator, and enough text to answer the question.
2. Collapse exact repeats of the same record at the same locator. Keep conflicting copies visible, even when their titles and IDs agree. If the source cuts off a page or a read fails, keep the visible hits and mark the search partial. Report the omitted page, locator or limit. An empty partial search leaves the answer unknown.

## Look up a stable ID

1. Match the exact ID inside the approved scope, including inactive revisions. Check the current marker and trace the named predecessor and successor links in both directions. Compare links from every visible revision of that ID into the observed lineage with the corresponding links back. A visible revision can contradict the record it points to even if the chain from the current record never reaches it. A current revision should be terminal. If it lists a successor, check that link and report the contradiction. Check each hop against the same identity, revision and source, and use supplied integrity evidence to verify the payload. Mark integrity unknown when corroborating evidence is missing. Report a mismatch, missing target, inconsistent backlink, cycle or conflicting current record explicitly. Recency alone cannot resolve a conflict.
2. Report the current candidate, its observed lineage, integrity and scope completeness separately. Certify uniqueness and complete lineage only when all required sources were read, the links agree, and the identity and integrity checks succeeded. A missing or unreadable entry leaves unseen duplicates and backlinks unknown. A complete, conflict-free read that finds no candidate can report absence within that scope.
3. If a source was truncated, continue from its recorded cursor within the same authorized scope and budget. For an unreadable record or broken link, ask for the specific missing material or a corrected snapshot. Repeat the affected lookup and carry forward any gaps that remain.

## Worked example

The supplied snapshot `handbook-3` has the following visible rows. A matching integrity result here represents a comparison to the supplied manifest. Its missing entries stay unknown.

| Project | Stable ID | Revision | State | Topic | Locator | Previous | Next | Integrity |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| atrium | L17 | 3 | active | lamp | p1:1 | 2 | - | match |
| atrium | L17 | 3 | active | lamp | p1:1 | 2 | - | match |
| atrium | L17 | 2 | superseded | lamp | p1:2 | - | 3 | match |
| atrium | L24 | 1 | active | lamp | p1:3 | - | - | match |
| atrium | L27 | 1 | stale | lamp | p1:4 | - | - | match |
| annex | L17 | 3 | active | lamp | p1:5 | - | - | match |
| atrium | V11 | 4 | active | vent | p1:6 | 3 | - | match |

The approved scope is `atrium` in `handbook-3`. The source inventory records which parts fit the read limits.

| Source | Read status |
| --- | --- |
| page 1 | read |
| page 2 | truncated |
| legacy.md | unreadable |

Search for “lamp” returns `L17@3 p1:1` and `L24@1 p1:3`. The search is partial, with page 2 and `legacy.md` omitted. Looking up ID `L17` gives current candidate `L17@3 p1:1` and the observed link to `L17@2 p1:2`. Both visible rows match the manifest. Uniqueness and complete lineage remain unknown.

For a negative control, use the same visible rows in a fully readable packet whose inventory confirms these are all the records. Looking up `V11` still leaves lineage incomplete because revision 3 is missing. Report the broken link and request `V11@3` or a corrected snapshot. The manifest match for revision 4 can establish that row's integrity only.

For a second control, keep that full inventory and change the `Next` field of both repeated `L17@3` rows to revision 4 without supplying revision 4. The current marker and valid predecessor do not establish complete lineage. Report the missing successor and request a corrected snapshot.

For an incoming-link control, keep the fully readable packet and add a manifest-matching, superseded `L17@1` at `p1:8` with `Next` set to revision 2. Leave `L17@2` with no predecessor. The candidate remains `L17@3 p1:1`. Report the inconsistent link from `p1:8` to `p1:2`, withhold uniqueness and complete lineage, and request a corrected snapshot.

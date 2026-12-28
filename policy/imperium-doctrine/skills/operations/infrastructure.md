# Infrastructure as code

Role: shared. Lane: core. Load when: changing or applying Terraform, Pulumi, Kubernetes manifests or similar infrastructure definitions, or reviewing supplied network evidence, a proposed network design or supplied device configuration for a proposed change, or rehearsing an application archive recovery.

Apply the [operations shared rules](SKILL.md#shared-rules); secrets follow [environment configuration](../environment-configuration/SKILL.md#secret-handling).

- Plan before apply: run the plan or preview (`terraform plan -out`, `pulumi preview`, `kubectl diff`) and keep its output as the evidence for the change. Apply only that saved plan, or re-plan if the code or state changed.
- Destructive-diff gate: when the plan destroys, replaces or recreates a resource, list each one with its data-loss impact and stop for user authority before applying.
- Never apply to a shared environment (staging, production or anything others use) without user authority through root. Where the host has a git guard, it denies subagents `terraform` or `tofu` apply and destroy, `pulumi` up and destroy, `kubectl` apply, delete, replace, create and patch, and `helm` install, upgrade, uninstall and rollback, whatever the target; nothing enforces root's side, so this rule binds root for every tool.
- Never hand-edit state files or resources managed by code; use the tool's import, move or state commands, and record each.
- Grant the least privilege the change needs, and report any widened permission, network exposure or public endpoint.
- Give a cost estimate for new or resized resources (the tool's estimate or a stated calculation), marked as an estimate.

## Network operations from supplied evidence

Use this section for diagnosis of DNS, addressing, routing or service reachability, or for a proposed network design. Open [configuration review](#review-a-proposed-configuration-change) for supplied router or switch configuration reviewed against a proposed change. Use [debugging](../debugging/SKILL.md#investigation) for incident causality and [architecture](../architecture/SKILL.md#review-and-handoff) for design decisions and handoff. Apply the [operations shared rules](SKILL.md#shared-rules) to any separately assigned change.

Supplied records only. Verify that the device or service, client segment, time window and artifact fall within the authorized scope before using its contents. Work from redacted inventory, configuration excerpts, traces or status exports tied to the incident or design revision. Leave out-of-scope contents unread and request a scoped extract from the owner. An incomplete record can support a limited finding. Label the uncovered part unknown and name the owner and evidence needed.

### Diagnose a supplied incident

Start with the affected client segment, intended destination and first failing interval. Match the source and destination, IP family, routing domain and timestamps across the supplied artifacts. Compare with the last known good record where available. Keep one row per expected device export with device ID, revision or observation time, scope, artifact locator and outcome. Retain skipped, timed out or unauthorized entries as unavailable. If an owner-supplied batch report lists concurrency or per-request deadlines, retain those settings and identify which results completed within them.

1. **Link** — Compare link state, negotiated speed and duplex. Calculate receive and transmit error and drop deltas over a stated interval using the same device, interface and counter epoch. Correlate a rise with the interval and direction of the symptom. A reset, wrap with an unknown counter width, or old sample leaves the delta unknown. A high receive error delta supports investigating that link and its peer, with direction and timing as the evidence for the owner.
2. **Addressing** — Compare the client's observed address, prefix and gateway with the intended segment and DHCP lease or reservation. For an address mismatch, distinguish an observed wrong lease from an absent lease record. Request the matching lease and scope from the DHCP owner before assigning a cause.
3. **Routing** — Compare the current route for the affected prefix in the correct routing domain, its next hop and return-path evidence. In a supplied BGP snapshot, match neighbor and transport state, import or export policy for that prefix, and the accepted and installed route records. An Established session only confirms the adjacency. Missing route evidence leaves route selection unknown. A matching, complete snapshot that shows no route supports a routing finding.
4. **Name resolution** — Match the resolver actually used by the affected client to its lease or static settings. Compare the requested name, response code, answer and expected local record. A timeout and an NXDOMAIN answer imply different follow-ups. Compare with supplied address-based evidence from the same segment and interval to separate name failure from endpoint reachability.
5. **Policy and service** — Compare the intended flow with the applicable rule and supplied decision record, then correlate any application response or error with that request. A matching deny supports a policy finding. An allowed flow with a correlated application error belongs with the service owner. Missing return-path, policy or application evidence leaves that part open.

Report the first layer with evidence of a fault and any earlier layer with incomplete evidence. Identify the artifact and timestamp supporting each finding. Mark stale artifacts, missing records or conflicting scope as unknown for the affected interval. Recommend the smallest next evidence request or design correction. When earlier evidence is incomplete, report the observed fault and mark its priority in the causal chain provisional. Keep the earlier layer unknown.

### Review a proposed network design

1. Inventory the gateway, access points, switches, addressing and reservations by zone. Record ownership and device capabilities that matter to the design, such as tagged VLAN support by port and client isolation by SSID. Map each prefix and gateway to its routing domain. Record the DHCP authority, local name owner and fallback resolver for each segment, including which local names the fallback must still answer. Flag conflicting ownership or unsupported device capabilities for the design owner.
2. Link end-device and SSID placement to a traffic matrix with source zone, destination zone, service and expected allow or deny. Trace the intended management path separately from client access. For a design using an established VPN, tie each peer's permitted routes to the matrix and record peer revocation ownership and local recovery criteria.
3. Record the operator question, expected signal, unit, time window, decision threshold and response owner. For a synthetic design example, a supplied office-segment export triggers resolver-owner review when it shows at least three resolver failures per minute for two consecutive minutes. The resolver owner compares the source timestamps with the affected interval and leaves the signal from the export unverified if it omits the segment or either minute.
4. Hand off each ordered stage with its owner, approved change window, acceptance check and restore criterion. Define the expected reachability, permitted and denied flows, resolver behavior and management continuity for each client segment. Require a recoverable management path with current owner evidence. A stage packet with missing evidence or a missing criterion leaves design readiness pending. Record design review separately from rollout approval. During an independently authorized rollout, verify the recorded checks before the operator advances to the next segment.

### Review a proposed configuration change

- Match the device identity, declared role, configuration revision and change window to the proposal. Compare the current and proposed artifacts against the inventory and traffic matrix. Trace overlapping prefixes within a routing domain, stale references to missing interfaces, zones or policies, and changes to the management path to specific proposed edits. Confirm that the proposed DHCP and resolver settings match the recorded owner and segment.
- For a router or switch change, record the approved management path, recovery path, restore artifact and responsible operator. Specify the before and after state the operator must compare for the affected interfaces, routes, policy decisions and client segments. If evidence for management continuity or rollback is missing, withhold readiness and send that gap to the operator.
- Give a review verdict with the exact affected definitions, expected observation and restore criterion. Recording a candidate as review-ready gives the operator evidence for the existing change process. Apply and persistence follow the existing approval authority. If persistence is in scope, the approved operator uses accepted post-change evidence before saving.

### Worked evidence reviews

The following synthetic records illustrate how to apply the checks.

| Supplied evidence | Decision and handoff |
| --- | --- |
| A client on the office segment has a matching lease, route and successful address-based service trace. The same resolver used by that client returns NXDOMAIN for an expected local name in the failure interval. | The first evidenced failure is name resolution. Ask the resolver owner for the local record registration at the trace timestamp. |
| The office client trace has the same NXDOMAIN, but the supplied link snapshot predates the failure. | Name resolution is an evidenced fault. Link remains unknown and the ordering of faults is provisional. Ask the link owner for a matching interval. |
| The only successful DNS status sample is from another segment and the affected client's lease contains no resolver. | The other segment's sample leaves resolver health for the client segment unknown. Request that segment's lease and resolver trace. |
| The same access port records 40 to 52 receive errors over 60 seconds, with unchanged counter epoch, link up and matching negotiations. The client interruption overlaps the rise. | Link is the first evidenced fault domain, with +12 receive errors in the incident interval. Hand the two timestamps and port identity to the owner to compare the link and its peer. |
| The same pair of counters spans an earlier boot. The only link snapshot predates the interruption. | The reset yields an invalid delta and leaves link state unknown in the failing interval. Request comparable exports. |
| A neighbor shows Established in the incident interval, with its affected prefix unavailable in the supplied route export. | Adjacency is observed and reachability unknown. Ask the routing owner for the prefix's import decision and installed route in the matching routing domain. |
| The two-zone design has supported SSID placement, owned DHCP scopes and resolvers, and a flow matrix. Its first stage packet names the stage owner and approved window and includes a current local-console management recovery record. The supplied rehearsal shows the expected local answer, allowed service and denied guest-to-management flow from the staged client, with management access retained. The operator will restore if either the client checks or management access fails. | Mark the design review-ready. Hand the stage packet to the change owner. Rollout approval remains pending. |
| The same stage packet has the client and management evidence, but no restore criterion. | Keep design readiness pending. Ask the change owner to record the restore criterion before seeking rollout approval. |
| The proposed switch revision introduces an overlap in one routing domain and points the guest policy to an undefined zone. A skipped device export leaves management recovery unknown. | Withhold readiness. Cite the two proposed definitions and ask the change owner for corrected inputs and scoped recovery evidence. |

## Application archive recovery

Use the [backup rehearsal contract](SKILL.md#backup-restore-rehearsal) for destination authorization, objectives, timing, receipt and disposal. Obtain the expected digest, member inventory and minimum recoverable point from the recovery owner. Reject unapproved paths, collisions, links, incomplete records and stale recovery points before writing. Ask the owner for a complete current export when preflight fails. Use the intended application to establish native readback.

The Node.js 24 workshop fixture is a gzip archive of JSON members with `name` and `text` fields. Its manifest records sequence 42 and its session is the essential record. Pass the export, approved digest, minimum sequence and authorized canonical directory. Use an isolated empty target with a sole writer.

```javascript
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { open, readFile, readdir, realpath, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { gunzipSync } from 'node:zlib';

const manifestName = 'manifest.json';
const sessionName = 'session.json';
const maxArchiveBytes = 16_384;
const maxExpandedBytes = 32_768;

/** Read to EOF within the compressed limit, or reject on the extra byte. */
export async function readBounded(archive) {
  const buffer = Buffer.alloc(maxArchiveBytes + 1);
  let length = 0;
  while (length < buffer.length) {
    const { bytesRead } = await archive.read(buffer, length, buffer.length - length, null);
    if (bytesRead === 0) return buffer.subarray(0, length);
    length += bytesRead;
  }
  assert.fail('archive size limit exceeded');
}

async function readArchive(source, digest) {
  const archive = await open(source, 'r');
  try {
    const bytes = await readBounded(archive);
    assert.equal(createHash('sha256').update(bytes).digest('hex'), digest, 'archive identity mismatch');
    const content = gunzipSync(bytes, { maxOutputLength: maxExpandedBytes });
    return JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(content));
  } finally {
    await archive.close();
  }
}

function selectMembers(members) {
  assert.ok(Array.isArray(members), 'invalid archive inventory');
  const names = members.map((member) => {
    assert.ok(member && typeof member.text === 'string', 'invalid member');
    assert.ok(Object.keys(member).length === 2, 'unsupported member metadata');
    assert.ok([manifestName, sessionName].includes(member.name), 'unsafe member name');
    return member.name;
  });
  assert.equal(names.length, new Set(names).size, 'duplicate member');
  assert.equal(names.length, 2, 'missing essential member');
  return new Map(members.map(({ name, text }) => [name, text]));
}

/** Restore the synthetic export and return its readback receipt, or reject on a failed check. */
export async function restoreArchive({ source, digest, minimumSequence, target, approvedTarget }) {
  const destination = await realpath(target);
  assert.equal(destination, approvedTarget, 'unexpected restore target');
  assert.deepEqual(await readdir(destination), [], 'restore target is occupied');

  const members = selectMembers(await readArchive(source, digest));
  const { sequence } = JSON.parse(members.get(manifestName));
  assert.ok(Number.isSafeInteger(sequence) && sequence >= minimumSequence, 'stale or invalid archive');
  const record = members.get(sessionName);
  const session = JSON.parse(record);
  assert.deepEqual(session, { id: 'workshop-42', title: 'Clay basics' }, 'invalid session record');

  const restored = join(destination, sessionName);
  await writeFile(restored, record, { flag: 'wx' });
  const readback = JSON.parse(await readFile(restored, 'utf8'));
  assert.deepEqual(readback, session, 'unexpected session readback');
  return { digest, destination, sequence, session: readback };
}
```

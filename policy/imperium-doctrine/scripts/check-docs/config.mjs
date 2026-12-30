// Configuration of the docs checker: every limit, path and rule input in one place.

/** Limits, paths and rule inputs read by every check. */
export const CONFIG = {
  entryFiles: ['IMPERIUM.md', 'AGENTS.md', 'CLAUDE.md', 'workflows/AGENTS.root.md', 'workflows/AGENTS.leaf.md'],
  entryBudgetBytes: 10000,
  // The root workflow is injected whole by the SessionStart loader (9,500-char cap minus its directive).
  // The plan README is part of the pinned tools: its budget is its present size, so each update of the pin raises it here.
  fileBudgets: { 'workflows/AGENTS.root.md': 8800, 'scripts/plan/README.md': 53643 },
  otherBudgetBytes: 16000,
  // Plan documents are transient (deleted at completion), and scripts/plan is a pinned copy whose code is sized at its
  // source. Its README has its own entry above, so growth is seen when the copy moves
  // (it equals the size on purpose: each pin update raises it).
  budgetExemptDirs: ['docs/plans', 'scripts/plan'],
  skillMaxLines: 500,
  descriptionMax: 1536,
  descriptionWarn: 400,
  // Skill folders are exempt: SKILL.md uses frontmatter and supporting files load through it.
  roleDirs: ['workflows', 'guides', 'templates', 'profiles'],
  // GitHub issue and PR templates are copied into each repository's .github/ and are not Doctrine docs: no H1 or Role line.
  githubTemplateDirs: ['templates/github'],
  // The Lane tag is optional until every file carries one; a tagged line keeps its role word first.
  roleLine: /^Role: (root|leaf|shared)\.( Lane: (core|claude|imperium|codex|antigravity)\.)? Load when: .+/,
  forbiddenSkillKeys: ['context', 'disable-model-invocation', 'allowed-tools'],
  excludeDirs: ['tests', 'node_modules', '.git'],
  optionalMissingPrefixes: ['local-paths/'],

  // Mapping of every guide, workflow and profile to its skill, agent, merge, stub or reference.
  docMap: 'scripts/doc-map.json',
  mappedDirs: ['guides', 'workflows', 'profiles'],
  mapKinds: ['skill', 'merge', 'agent', 'stub', 'reference', 'split', 'role-line'],
  mapStatuses: ['planned', 'done'],

  // Skill descriptions. New and edited descriptions: at most 250 characters, "Use when" (shared) or "Root only."
  // (Role: root). Descriptions unchanged since the rule was introduced are listed by hash and keep the older limits;
  // editing one ends its exemption.
  skillDescriptionMaxNew: 250,
  legacyDescriptions: {
    'ci-and-hardware': '77160aef951bcc75',
    'containers': 'af10cb43c53393f3',
    'git-publication': '7df79ba895c9ca40',
    'github-actions': '6e708881d676238b',
    'implementation-planning': '04f1c7ce6b1fa099',
    'media-analysis': 'eb827c34b15c41dc',
    'recovery': '6a5f5fcfd948cb05',
    'research': 'b3ac648f60a40c31',
    'review-gates': '23b4b9e70936e1a4',
    'worktrees': '682155af7f1f1914',
  },

  // Plugin agents (agents/*.md).
  agentsDir: 'agents',
  agentKeys: ['name', 'description', 'tier', 'model', 'skills'],
  // Every agent's canonical `tier:` is a minimum-tier default: economy or specialist, never frontier, never missing.
  // The Claude `model:` line is derived from it (scripts/agent-models.mjs).
  agentTiers: ['economy', 'specialist'],
  agentDescriptionMax: 200,
  agentDescriptionPrefix: 'Doctrine leaf:',

  // The leaf index, whose rows may name a root-only skill only in a "Never" Load cell.
  leafEntrance: 'workflows/AGENTS.leaf.md',
  leafIndexHeading: 'Leaf index',

  // Startup and listing budgets, in characters. Guards against growth, set just above the planned after-state.
  // 0.8.1 (DCT-COVERAGE slice A): leafStartup 16,530 to 16,680 and rootStartup 23,700 to 23,850. Leaf startup measured
  // 16,530 of 16,530 and root 23,644 of 23,700, so no row or description could grow. The coverage slices add about
  // 106 characters of leaf-index row words (each in one row) and about 100 characters of skill descriptions, which
  // the root skills index injects; each increase is the planned after-state of those slices, not slack.
  // 0.10.0 (DCT-UX-JOURNEYS): one trigger row in each index for the user-journeys skill, rootStartup to 23,950 and
  // leafStartup to 16,800, the planned after-state.
  // 0.11.0 (DCT-NT-B): the everyday-tasks skill adds one skills-index line (root) and one leaf-index row; rootStartup to
  // 24,020 and leafStartup to 16,880, the planned after-state. The two-tier index (T1) is meant to return this headroom.
  // 0.13.0 (DCT-SWARM/1): the swarm skill's index line and owner-index row are paid for by eight shorter skill
  // descriptions (root measured 24,009 before, 24,002 after); rootStartup lowered to 24,010 so the net delta stays <= 0.
  // 0.14.0 (DCT-LEAFDRAFT/1): the implementer profile and the leaf entrance's Pushing row now carry the leaf push and
  // draft PR rule (about 175 characters); leafStartup to 17,060, then 17,140 for the train merge (peer-messaging line plus the restored reuse line and implementer push row).
  // 0.15.0 (DCT-GUIDE2WF/1): one owner-index row for the procedure workflows and one skills-index line naming the saved
  // workflows, split into routine procedure and feature-swarm lines; rootStartup to 24,377, the planned after-state.
  // DCT-LANES S5/S6 measure Claude root/leaf at 24,290/17,625 and Imperium leaf/floor at 17,575/5,858.
  // 2026-12-22 (0.17.1, DCT-RULE/voice): the voice rule's body-sentence paragraph and the restored personality files (the
  // Machiavelli file is the longest persona) grow root startup; rootStartup 24,400 to 25,450, root measured 25,443 of 25,450.
  // 2026-12-22 (0.17.1, DCT-RULE/2026-12-22, issue #137): one sentence in the leaf entrance's commit step on the channel and
  // read-back of PR and commit text; leafStartup 17,700 to 17,770 (measured 17,763) and imperiumLeafStartup 17,650 to 17,720
  // (measured 17,713), the planned after-state.
  // Lane B (Imperium) budgets follow the measurement of the 0.19.0 train: floor (AGENTS.md plus IMPERIUM.md) 5,858, set
  // to 5,860; leaf startup 17,706, within the 17,720 set above.
  // 2026-12-27 (0.19.0, DCT-QUEUE/1): the request queue section of the root workflow, after trimming about 600 characters
  // elsewhere in that file; rootStartup 25,450 to 26,050, root measured 26,049.
  budgets: { rootStartup: 26050, leafStartup: 17770, imperiumLeafStartup: 17720, imperiumFloor: 5860, hostEntry: 1700, skillDescriptionsTotal: 3600, agentDescriptionsTotal: 2000 },
  sessionStartHook: 'scripts/hooks/session-start.mjs',
  personalitiesDir: 'personalities',
  // Plugin data directory used for the measurement (the persona part names a path in it); a typical install path.
  budgetDataDir: 'C:/Users/user/.claude/plugins/data/doctrine-imperium-doctrine',
  // Plugin root as the hook output names it, so the measurement does not depend on the checkout path; a typical
  // plugin-cache install path (72 characters).
  budgetRootDir: 'C:/Users/username/.claude/plugins/cache/imperium-doctrine/doctrine/0.5.3',
  resultTemplate: 'templates/subagent-result.md',
  resultCompactHeading: 'Compact schema',

  // Rules reachability.
  rulesBaseline: 'tests/rules-baseline.json',
  ruleEntrances: ['CLAUDE.md', 'AGENTS.md', 'IMPERIUM.md'],
  normative: /\b(never|must|only|always|do not)\b/i,

  // Lanes (rules 14 and 15). A file's lane is the Lane tag of its Role line, else the first matching path default
  // (a trailing slash matches a directory); files with neither are not lane-checked. Core text must not name host
  // tokens or link host-lane files, except in a "(Claude lane)" or "(Imperium lane)" section; the host entries
  // are the only link targets that are allowed.
  lanes: {
    values: ['core', 'claude', 'imperium'],
    pathDefaults: [
      ['AGENTS.md', 'core'], ['CLAUDE.md', 'claude'], ['IMPERIUM.md', 'imperium'],
      ['agents/', 'core'], ['guides/', 'core'], ['profiles/', 'core'], ['skills/', 'core'], ['templates/', 'core'], ['workflows/', 'core'],
      ['commands/', 'claude'], ['hooks/', 'claude'], ['scripts/', 'claude'], ['.claude-plugin/', 'claude'],
    ],
    hostEntries: ['CLAUDE.md', 'IMPERIUM.md'],
    hostTokens: [
      { text: 'subagent_type' }, { text: 'SendMessage' }, { text: 'SubagentHandback' }, { text: 'TaskStop' }, { text: 'mcp__' },
      { text: 'hardware_lock' }, { text: '/hwlock' }, { text: 'Skill tool', ignoreCase: true }, { text: 'plugin hook', ignoreCase: true },
      { text: 'spawn_agent' }, { text: 'context_load' }, { text: 'respond_permission' }, { text: 'wait_for_turn' },
    ],
    sectionSuffix: /\((?:Claude|Imperium) lane\)\s*$/,
    // Rule 15 verifies the Imperium entry against the owners of the leaf floor.
    floorMarkersActive: true,
    floorEntry: 'IMPERIUM.md',
  },

  // Swarm trigger lexicon (rule 17): orchestrations/triggers.json must agree with skills/swarm/SKILL.md.
  swarmLexicon: 'orchestrations/triggers.json',

  // Built-in workflow scripts (rule 16): workflows/*.js, listed in plugin.json `workflows`.
  workflowScriptsDir: 'workflows',

  // Eval coverage: a skill is covered by evals/<name>-skill/prompt.md or exempted in this README section.
  evalsReadme: 'evals/README.md',
  evalsExemptHeading: 'Skill coverage exemptions',
  // Privacy scan of committed learning.
  // Conflict markers: fixtures that must hold one, by exact path.
  conflictMarkerExempt: [],
  privacyFiles: ['learning/failure-catalog.md', 'learning/failure-catalog-ci.md'],
  privacyMarker: '<!-- example-path -->',
};


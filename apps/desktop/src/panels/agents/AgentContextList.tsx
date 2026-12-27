// What the agent's latest model call read, by category with sizes, and the skills it loaded.

import { ROOT, formatTokens, type SessionState } from "@imperium/client";

import { contextCategories, loadedSkills } from "../../sessions/agentNotes.ts";

export function AgentContextList({ session }: { session: SessionState | undefined }) {
  const categories = contextCategories(session?.breakdowns[ROOT]);
  const skills = loadedSkills(session?.entries ?? []);
  return (
    <section aria-label="Context">
      <h4>Context</h4>
      {categories.length === 0 ? (
        <p className="muted">No model call yet.</p>
      ) : (
        <ul>
          {categories.map((category) => (
            <li key={category.key}>
              {category.label}: {formatTokens(category.tokens)}
            </li>
          ))}
        </ul>
      )}
      <p>{skills.length === 0 ? "No skills loaded." : `Loaded skills: ${skills.join(", ")}`}</p>
    </section>
  );
}

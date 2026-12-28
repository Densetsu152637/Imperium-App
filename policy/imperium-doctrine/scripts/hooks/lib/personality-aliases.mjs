/** Renamed personality files, so that a saved selection keeps loading its replacement. */
const RENAMED = new Map([['sebastian_michaelis.md', 'sebas_tian.md']]);

export const currentPersonality = (name) => RENAMED.get(name) ?? name;

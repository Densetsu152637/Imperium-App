// Who may stand for a node: only a pull request from the repository itself, by someone who may push to it.
const INSIDERS = ['OWNER', 'MEMBER', 'COLLABORATOR'];

export const isTrusted = (pull) => pull.fork === false && INSIDERS.includes(pull.association);

# Language guide: Solidity

Role: shared. Lane: core. Load when: writing or reviewing Solidity smart contracts.

## Paradigm

- Contract-oriented with minimal state: small contracts and libraries, explicit state machines with enums and modifiers, pure and view functions for computation. Every state change is a costly, public, irreversible transaction, so correctness and security dominate.

## Conventions

- Follow the Solidity style guide: `PascalCase` contracts and events, `camelCase` functions and variables, `UPPER_CASE` constants, `_` prefix for internal and private functions where the project uses it; order layout as pragma, imports, types, state, events, errors, modifiers, functions.
- Pin the compiler version (`pragma solidity 0.8.x;`) in deployable contracts.
- Format with `forge fmt` (Foundry) or prettier-plugin-solidity; lint with Solhint.
- Errors: custom errors with `revert` (`error InsufficientBalance(uint256 available);`), `require` for input validation; NatSpec comments on public interfaces.
- Reuse audited libraries (OpenZeppelin Contracts) rather than reimplementing tokens, access control or upgrade patterns.

## Safety

- Reentrancy: follow checks-effects-interactions and use a reentrancy guard on functions that make external calls.
- Never use `tx.origin` for authorisation; use `msg.sender` with explicit access control.
- Validate external call results. A low-level `call` returns `false` instead of reverting. A token balance display must preserve a precision lookup failure and withhold the scaled amount until the scale for that chain and token has been verified.
- Unbounded loops over growing arrays can exceed the block gas limit and lock funds.
- Upgradeable contracts: preserve storage layout across versions; initialise implementation contracts.
- Oracle and price manipulation, front-running and signature replay (use nonces and chain IDs) are design-level risks; review them explicitly.

### Token balance display

Use the validated precision for the matching chain and token. This offline TypeScript example takes a decoded unsigned balance and a precision lookup result. Callers can keep the raw amount from their inputs while display waits for verified metadata.

```typescript
export type PrecisionLookup =
  | { ok: true; decimals: number }
  | { ok: false; failure: Error };

export type TokenDisplay =
  | { status: 'available'; display: string }
  | { status: 'withheld'; failure: Error };

export function formatTokenBalance(raw: bigint, precision: PrecisionLookup): TokenDisplay {
  if (!precision.ok) return { status: 'withheld', failure: precision.failure };

  const scale = precision.decimals;
  if (!Number.isInteger(scale) || scale < 0 || scale > 255) {
    return { status: 'withheld', failure: new RangeError('Invalid token precision') };
  }

  const digits = raw.toString().padStart(scale + 1, '0');
  const display = scale === 0 ? digits : digits.slice(0, -scale) + '.' + digits.slice(-scale);
  return { status: 'available', display };
}
```

## Performance

Gas is the performance metric.

- Prefer custom errors over revert strings, because they are cheaper to deploy and to revert with.
- Prefer `constant` and `immutable` over storage variables for values fixed at compile or deploy time, because they avoid storage reads.
- Prefer caching storage variables in local memory variables when read more than once in a function, because each storage read costs far more than a memory read.
- Prefer `calldata` over `memory` for read-only external function array and struct parameters, because it avoids copying.
- Prefer packing small storage variables into one 32-byte slot (ordering fields by size), because slots are the unit of storage cost.
- Prefer mappings over arrays for lookups, and events over storage for data only needed off-chain.
- Prefer `unchecked` blocks only for arithmetic proven not to overflow (for example loop counters bounded by a length), because Solidity 0.8 checks overflow by default.
- Prefer batching operations in one transaction over many small transactions where the design allows.

## Workloads

- Tokens and DeFi: audited standards (ERC-20, ERC-721, ERC-4626), pull over push payments, explicit limits and pause mechanisms.

## Tooling

- `forge fmt --check` and `solhint 'contracts/**/*.sol'`
- `forge test` with fuzz and invariant tests (or Hardhat tests)
- Static analysis: Slither; symbolic analysis with Mythril where useful
- Gas reports: `forge snapshot` or `forge test --gas-report`, or hardhat-gas-reporter

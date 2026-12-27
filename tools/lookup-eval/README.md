# lookup-eval

Measures whether the built-in `lookup` tool earns its place: the same model answers the same items
with and without it. The result is a record, `docs/eval/lookup-l8.json`, with the verdict `pass`,
`fail` or `not shown`.

## Sets

`sets/` holds 100 definition items (WordNet), 100 signature items (Rust standard library and Python
documentation) and 50 control items that need no reference. Each item names its answer keys; any
one of them counts. A definition is right when the answer holds a key phrase (case and spacing
ignored), a signature when it holds the expected signature after whitespace normalisation, and a
control item counts against the tool when the model called `lookup` at all.

The keys are checked against the pinned packs before any model call (`verify-keys`): a key no
passage holds stops the run, so that a mistake in a set is fixed rather than scored.

## Running

Build the three core packs with `lookup-packs build` into a temporary folder, then:

```sh
node tools/lookup-eval/lookup-eval.mjs verify-keys --packs <dir> --server <imperium-core>
node tools/lookup-eval/lookup-eval.mjs latency --packs <dir> --server <imperium-core> > ci.json
node tools/lookup-eval/lookup-eval.mjs run --packs <dir> --server <imperium-core> \
  --imperium <imperium> --root-model <base url> --model-id <id> --local --ci-latency ci.json
node tools/lookup-eval/lookup-eval.mjs check docs/eval/lookup-l8.json
```

Run `latency` on the CI runner and `run` on the reference PC. `run` uses its own temporary
`IMPERIUM_HOME`, one model, one run at a time (500 runs). Both arms go through
`imperium run --headless --json`; only the `with` arm passes `--flag lookup=true`. The server needs
what it needs in the app: resource cap units and confinement. A missing tool stops the run.

Latency is measured on `imperium-core lookup-serve` itself: the first call of a fresh process
(cold), one warm-up call, then the median over every definition and signature query.

## Bars

`pass` needs sets of at least 100, 100 and 50; a gain of at least 10 points for definitions and for
signatures, each with the lower end of its paired 95 % bootstrap interval above 0 (fixed seed,
10,000 resamples); `lookup` calls on at most 15 % of the control items; a warm median under 500 ms;
the CI figure beside it; and every run completed.

## The default

`mcp.builtin.lookup.enabled` is off unless a file sets it. The compiled default
(`LOOKUP_SERVER_DEFAULT`) may become on, a one-line change, only with a committed record that says
`pass`, was measured on the pack versions and SHA-256s that `packs/lookup.lock` publishes and on the
server's `lookup_schema`, and used sets of at least 100, 100 and 50. The `lookup_default` tests of
`imperium-core` check this when they run; the daemon never reads the record. A value you set
yourself, on or off, is kept either way. The default covers the core packs (`wordnet`, `rust-std`,
`python-docs`) and has an effect only where they are installed.

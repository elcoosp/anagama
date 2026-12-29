# Examples

Run the quickstart sample from the repository root after building the driver:

```bash
cargo build -p anagama-driver
./target/debug/anagama run examples/hello.ts
```

- `hello.ts` — the README quickstart: recursive `fib(10)` with `console.log`.
- `corpus/` — the pristine npm corpus manifest (`manifest.json`) and vendored
  packages (`vendor/`) exercised by the `corpus` integration test.
- `crates/anagama-driver/examples/ts/` — compiler pipeline samples covering
  arrays, objects, unions, JSON decode, field access, dispatch, and number
  formatting. They are plain `.ts` inputs; run any of them with
  `anagama run <file> --tier <tier>` or inspect one with `anagama explain`.

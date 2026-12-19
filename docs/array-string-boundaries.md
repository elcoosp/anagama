# Array and string boundary semantics — analysis and decisions

Status: recorded subset decisions (2026-12-15, sealed sweep-2 D6–D9).
Scope: D0 and the sealed tiers (T0/LIR/Clif/patch/wasm) where they differ.

This note records what the engine does at the boundaries of arrays and
strings, why the remaining divergences from JavaScript are not fixed yet,
and what each fix would cost. It exists so the next agent does not
re-litigate the same options.

## Representation facts

- Arrays in the sealed ABI are raw pointers to a fixed-length block
  `[len, elem0, elem1, ...]` allocated by a bump allocator. `LOAD_ARR`
  and `STORE_ARR` are bounds-guarded per backend; there is no capacity
  word and no way to grow an allocation in place.
- D0 arrays are `ArrVal` (a `Vec` plus named props) behind `Rc`; RefVm
  arrays are `HeapObj::Arr(Vec<i64>)` behind heap ids.
- Strings are byte-backed (`[byte_len, bytes...]`). There is no UTF-16
  representation, and no tag distinguishes a string from an array at a
  raw pointer.
- There is no `undefined` value in the sealed ABI. The checked get uses
  `NaN` as its out-of-bounds sentinel (`null`/0 for `Ptr` slots).

## D6 — out-of-bounds array store

Today: T0 Errs (`array index 9 out of bounds (len 3)`); RefVm, Clif,
patch and wasm skip the store (the value is dropped, the array is
unchanged). JavaScript extends the array (`a[9] = 5` makes `length`
10, with holes).

Options:

1. **Consistent clean Err.** RefVm is trivial. Clif needs a branch to a
   trap block mid-LIR-block (the frontend bookkeeping is the hazard
   that stopped this in Batch OD), or a host check call on every store
   (a real cost on the hottest instruction class). The aarch64/x86
   stencils already branch on the bounds guard, so redirecting that
   branch to an abort call is local; wasm has an `If` structure.
2. **JavaScript length extension.** Requires either a capacity word
   (every array allocation site in every backend must write it) or
   id-based arrays on CG tiers (a full ABI change). Both are L-sized.
3. **Keep the skip.** Silent data loss; rejected as an end state.

Decision: option 1 (Batch PAH17 design, agent28): one shared abort host
`anagama_array_oob(idx, len)` printing T0's exact message and exiting 3;
Clif branches to a cold trap block (never touching the `blocks` vec,
sealing only the two fresh single-predecessor blocks, leaving the
builder in the continuation block); patch stencils redirect their
existing bounds branch to an abort tail (18 words aarch64 / 65 bytes
x86); wasm uses `Else Unreachable` inside its existing `If`; RefVm
returns the T0 Err. No corpus lib flips (the corpus runs D0, which
already does JS length extension and is untouched; D1 skips upstream
until changed separately). Option 2 is not planned. Recorded subset
until this lands.

## D7 — out-of-bounds array read

Today: the NaN sentinel. Arithmetic coincides with JavaScript
(`undefined + 1` is NaN), but printing shows `NaN` (JS `undefined`),
`typeof` says `"number"` (JS `"undefined"`) and `a[9] === a[9]` is
false (JS true). T0 returns `Value::Void` and prints `undefined`, but
its static `typeof` is also `"number"` and a later typed consumer can
Err (`expected number, got undefined`).

Option considered: a **magic NaN payload** as the sentinel, recognized
by print/typeof/string conversion. This is NaN boxing without the box:
every numeric consumer (print, `typeof`, `String()`, concat, JSON,
comparisons, `Object.is`) must learn to treat the payload as
undefined, and one missed consumer is a new silent wrong. Equality
(`a[9] === a[9]` true) cannot be fixed this way at all without a real
tagged representation.

Decision: recorded subset. A real fix needs a tagged value
representation (undefined as a distinct tag), which is the union/tag
work already documented as NO-GO for the sealed tier
(`docs/union-tagging.md`).

## D8 — non-canonical indices

Static literal indices are now an explicit Err in the sealed tier
(Batch PAH6: negative, fractional, NaN, >= 2^32-1, folded through unary
+/-) instead of being truncated to an element.

Dynamic non-canonical indices still truncate (`a[i]` with `i = 1.9`
reads element 1; `a[i] = v` writes element 1). JavaScript treats them
as property accesses (`undefined` / an own property). Fixing this at
runtime needs a canonicality test folded into the bounds guard on every
backend (about 5 extra LIR instructions per access: compare the F64
index with its truncated round-trip, then OR a poison mask into the
index). That cost hits every array access, so it is deferred with D7
until a tagged representation exists (the property-write half cannot be
represented on fixed-layout arrays anyway).

## D9 — UTF-16 string semantics

JavaScript strings are sequences of UTF-16 code units: `.length`,
indexing, `indexOf` and slicing all count code units. Today:

- `.length`: T0/LIR count Unicode scalars; Clif/patch read the byte
  length header. Neither is UTF-16 (`"é"` is 1 unit, `"🙂"` is 2).
- `indexOf` and friends return byte offsets on every tier.
- `s[i]` returns the i-th scalar.

Options:

1. **UTF-16 storage.** Store strings as UTF-16 (`Vec<u16>`): exact, but
   rewrites every string helper, the string ABI and the host functions,
   and doubles ASCII memory.
2. **UTF-8 storage with UTF-16 length/index translation.** A new
   `STR_LEN` opcode (UTF-16 count) and index translation at each string
   access: O(n) per access, exact for length but expensive.
3. **Harmonize to one wrong-ish measure.** Cheap, but `.length` on
   non-ASCII stays wrong versus Node.

Decision: recorded subset. Option 1 is the only exact one and is a
representation project of its own; option 2 is the fallback if a corpus
lib needs BMP-accurate lengths. Lone surrogates and astral characters
are already outside the subset (`docs` records the D0-consistent
subset for relational string comparison).

### D9 update (2026-12-19) — `.length` unified as UTF-16 code units

Implemented the length half of option 2:

- `anagama_interp::utf16_len` (`chars().map(char::len_utf16).sum()`) is
  the canonical count. T0's `ArrayLen` Str arm and RefVm's `ARR_LEN` Str
  arm use it.
- New LIR `STR_LEN` (opcode 64) with the `ARR_LEN` operand shape, emitted
  by TIR lowering only when the operand's tracked type is `Str`. It is
  implemented in RefVm, by the Clif host `anagama_utf16_len`, by the
  aarch64/x86 stencils (host call), and by wasm (host import). `ARR_LEN`
  keeps array-header semantics because a raw pointer cannot be
  classified at run time.
- D1's `MemberLength`/`CollLen` emit `STR_LEN` for `Kind::Str`; array
  sites keep `ARR_LEN`.

Node-verified matrix (`node -e`): `"é".length === 1`, `"🙂".length === 2`,
`"a🙂b".length === 4` (not 3: `a` + surrogate pair + `b`), `"abc" === 3`.
Lone surrogates are not representable in the UTF-8-backed value type
(recorded; Node reports `"\uD800".length === 1`).

Iteration audit: `for-of` desugars to `idx < coll.length` plus char-based
indexing, so a UTF-16 bound would over-iterate astral strings. The
desugar now skips string iterations whose indexed value stringifies to
`""` or `"undefined"` (the OOB sentinel differs by tier: T0/sealed
`STR_CHAR` is `""`, D1 `STR_CHAR_AT` is `"undefined"`). Arrays are
excluded by a `typeof coll === "string"` guard, so holes/empty-string
elements still iterate. Verified on T0, RefVm, Clif and D1:
`"a🙂b"` visits 3 code points and `for (const v of ["", "undefined", "x"])`
still visits 3 elements.

Still recorded: indexing, `indexOf`, `slice`, `charCodeAt`, `split` and
the other string methods remain scalar/byte based; exact UTF-16
indexing needs option 1 (UTF-16 storage) or per-access translation.
The dynamic D0 VM still reports scalar counts for `.length` (it is the
D0 oracle, outside the sealed-tier unification and its char-based
consumers); D1 goes through RefVm/`STR_LEN` and matches Node.
wasm end-to-end coverage of `STR_LEN` needs a dedicated test: the
compiler path and the in-crate harness host registration are
implemented, but the `wasm-e2e` feature tests are not part of the
default gate.

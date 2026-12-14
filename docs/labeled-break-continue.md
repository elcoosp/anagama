# Labeled break/continue — design note (Batch AV) — IMPLEMENTED Batch AW

## Current state

`anagama-syntax` converts unlabeled `break`/`continue` to
`StmtKind::Break` / `StmtKind::Continue`. Labeled statements
(`Statement::LabeledStatement`) and labeled jumps
(`BreakStatement`/`ContinueStatement` with an optional label) hit the
"unsupported statement" catch-all or drop the label — i.e. they are
explicit parse errors today, never silently miscompiled (verified by
the Batch AT statement audit).

## Semantics needed

JS labels attach to any labeled statement; `break label` exits that
statement (usually a loop or block), `continue label` continues the
enclosing loop carrying that label. Labels are lexically scoped and
may shadow outer labels with the same name.

## Cost in D0 (`anagama-lower-dyn`)

`LoopCtx` already records `breaks`/`continues` patch lists per loop
plus a `try_depth` for unwinding. Label support:

1. `StmtKind::Break` / `Continue` gain an optional label name, or a
   new `LabeledBreak(String)` variant keeps the AST change additive.
2. `LabeledStatement` wraps its body; during lowering, pushing a
   named context onto the loop stack (loops only) or a break-only
   context (blocks).
3. `break L` searches the stack from innermost outward for `L`
   (shadowing = first match wins, which is exactly JS). If the target
   is not the innermost loop, the intervening loop contexts must
   still be popped and their patch lists resolved when their own
   lowering completes — the break jump is emitted now and patched by
   the target context at its `end`, so no extra bookkeeping is needed
   beyond recording the pc in the target's `breaks` list.
4. `continue L` requires the target to be a loop context; the jump
   patches to that loop's `start`/`cont_target`. Try/catch unwinding:
   `try_depth` of the target context must be used (existing field),
   and intervening `try` frames are exited by the same stack-unwind
   path unlabeled breaks already use.

Estimated D0 change: ~60 lines + tests. No bytecode changes (labels
resolve entirely at lowering time).

## Cost in D1 (`anagama-lower-dyn/src/d1.rs`)

D1 lowers the D0 bytecode leaders/blocks; break/continue are already
plain `Jump`/`JumpIfFalse` to resolved targets in bytecode, and D1's
phi/resume bookkeeping is driven by block structure, not loop nesting.
So D1 should inherit labeled jumps for free once D0 emits them —
same as for-of/for-in desugars. Verification = the usual all-backend
differential cases (nested loops with labeled break/continue, label
on a plain block, shadowed label).

## Cost in sealed TIR (`anagama-lower`)

The sealed tier lowers `StmtKind` directly. It would need the same
named-context stack (~40 lines) or an explicit Err. Recommendation:
implement with D0, Err in sealed tier initially (consistent with
for-in), promote when a typed test case needs it.

## Syntax changes

- `StmtKind::Labeled { label, body }` (body = boxed single stmt).
- `StmtKind::Break` / `Continue` keep their shape; new
  `StmtKind::LabeledBreak(String)` / `LabeledContinue(String)` avoid
  breaking the many exhaustive matches on the unlabeled variants
  (each consumer gains one arm; wildcard consumers are unaffected).
- `convert_stmt`: `Statement::LabeledStatement` →
  `StmtKind::Labeled`; break/continue converters read the optional
  label identifier.

## Risks / open questions

- `continue` to a non-loop label is a JS SyntaxError — must be an
  explicit lowering error (D0) / parse error (syntax), never a jump
  to a block start.
- Duplicate labels on nested statements are legal JS (shadowing) —
  innermost-match search handles this; do not error.
- Interaction with the Batch AT do-while desugar: a `break`/`continue`
  carrying a label inside a do-while body binds to its label, not to
  the do-while loop, so the "body contains break/continue → Err"
  guard must only reject *unlabeled* jumps (and jumps labeled with a
  label defined inside the body copy still bind inside — labels die
  with the copy because each copy is a separate labeled statement
  context... actually the desugar duplicates the body textually, so a
  labeled loop inside the body appears in both copies; a labeled jump
  to it binds to the nearest copy — sound).

## Recommendation — implemented in Batch AW as follows

Syntax + D0 + D1 inheritance landed; sealed-tier Err. Deviations
from the sketch: pending-labels Vec on Lower (drained by loop arms);
non-loop labeled statements push a block LoopCtx (is_loop=false);
unlabeled jumps search for the innermost *loop* context; errors go
through the existing `errors` vec. Known edge: `continue` to a label
on a do-while desugars to a block context and errors (D0) instead of
re-testing the condition — recorded, rare. Test matrix: labeled break from nested
loop, labeled continue in nested loop, labeled block break, shadowed
labels, continue-to-block-label Err, try/catch inside the labeled loop.

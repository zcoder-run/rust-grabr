# Publication and Recovery

Publication applies a planned batch one ownership transition at a time. A journal records the transition before destination content changes, allowing a later fetch to resolve interrupted work from recorded state and filesystem evidence.

## Applying a transition

Before publication starts, target paths and required staged payloads are validated. For each transition, publication verifies the prior manifest entry and destination observation, writes an intent, applies the content or ownership change, saves the confirmed manifest, and then clears the intent.

Additions use a no-clobber hard link. Updates prepare a sibling file and replace the target by rename while retaining a hard-link witness. Pruning removes a target only after revalidation. Adoption, reconciliation, and retirement change ownership state without replacing content.

## Recovery guarantees

Recovery can confirm a transition when the manifest and filesystem provide the expected evidence, or clear an intent when the change was not applied. It does not retry a target replacement or deletion. If the evidence is uncertain, recovery stops with an error instead of guessing.

Recovery uses the owner recorded in the journal, even if a different source makes the next fetch. It checks that owner's baseline and rejects transitions that would overlap another owner's paths. New owners are registered before journaling. A legacy journal for an initial addition or adoption can predate the first manifest.

A failure after some transitions are confirmed does not roll those transitions back. Each confirmed file remains part of the durable synchronization state.

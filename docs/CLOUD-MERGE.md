# Scroll: what a cloud-sync preview can promise

The pure Rust adapter in `app/src/cloud_merge.rs` prepares a candidate JSON value and a short Russian count summary. It never authenticates, reads credentials, opens a URL, or performs a write. The summary contains counts rather than titles, notes, identifiers or field values. Do not send the candidate to a different account or endpoint.

## Inputs and result

- `remote`: the **state value only** from the authenticated user's original `tush_state` row, not a row envelope, login reply or error. Pass an empty object only if the transport confirmed that the row is absent; errors are not an empty library.
- `portable`: the **state value only** from the Rust v2 backup exporter, including the supported library, progress, read flags, notes, bookmarks, and export timestamp. Local file paths, local-book data, device settings and account fields are not inputs.
- `overlay_remote(remote, portable)` returns a new candidate and a review summary, or a generic failure. Neither input is mutated. Reapplying the same data is idempotent. A rejected or no-op preview must not write a row or advance its version.

## What changes

Only supported fields in a supported row are changed; unrecognised remote fields and sections, if admissible, are retained as values, not reinterpreted. Supported local rows absent on the server may be added. If a local timestamp is strictly newer, known fields can update; a duplicate at equal time stays unchanged, and an equal-time disagreement keeps the server value and is counted. An absent local row never deletes remote data. Read marks merge by union, not by imposing the device's whole read list.

The original deletion timestamps take precedence over a stale row. Original bookmarks may use a different ID for the same book/chapter/page; an update preserves that original ID and unknown fields. When only an old-style deleted bookmark ID survives with no page to match, old local bookmarks not otherwise identifiable are skipped conservatively. This may skip a valid older bookmark; it is preferable to silently reviving a deliberate deletion. The preview reports the count.

The adapter fails closed on malformed or too-large JSON, unknown local fields, recognised credential-like fields, device-local paths and obvious signed URLs. It does **not** claim it can identify a secret manually entered into free-form text. Notes, book names and reading activity are user data: they should be shared with the user's own account only after explicit review. If an unknown remote section triggers rejection, do not remove it or retry with an empty state.

## Transport acceptance (outside this module)

1. Read the row for the signed-in user and pin both the account identity and row version. Distinguish an absent record from an error. Verify equivalent row ownership upon confirmation.
2. Show what data is involved and the counts; cancel makes no change. An equal candidate needs no request.
3. On explicit confirmation only, use a conditional update for the same version/identity, or a non-overwriting insert if absence was confirmed. A stale version/new row, switched account or permission error invalidates the plan: re-fetch and show a **new** preview, never silently upsert or retry the old body.
4. Sign-in, actual hosted API behaviour, Android storage and the real device require their own authorised tests. The synthetic merge tests do not establish any of these.

The module's tests use synthetic JSON; no provider credentials, real accounts, network, device or APK are required.

For the differential fixture, point `SCROLL_REFERENCE_JS` to the unmodified original `assets/www/app.js` at commit `50f9cda` and run `cargo test --locked --offline -p tush --lib cloud_merge::tests -- --include-ignored`. Node executes only the pinned original normalizer and sync-payload builder, generates a synthetic original state, and re-reads the Rust merge. It never evaluates the original network or account layer.

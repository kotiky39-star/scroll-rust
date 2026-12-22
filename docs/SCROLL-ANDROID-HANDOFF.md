# Scroll («Тушь»): user-document handoff

Reference: `kotiky39-star/scroll@50f9cda`; Rust baseline: `kotiky39-star/scroll-rust@471aeb5`. This is a source handoff, not an APK or a claim that the phone was tested. The Rust package `com.maxim.tush.rust` is intentionally distinct from the original.

## Local reading

- Use Android Files → **Open with / Share** → **Тушь Rust**. Only a granted, read-only `content://` stream is accepted. No shared-storage permission or writable document handle is requested. The Rust adapter spools the document privately so that providers may supply a pipe rather than a seekable FD. The user-selected source is never edited. The in-app Android import control explains this route; it is not an in-app system picker.
- Supported by the shared core: ordinary unencrypted stored/deflated ZIP and CBZ, JPEG/PNG/WebP/GIF. Individual images and archive entries are decoded on the worker. Hidden/housekeeping entries, directory entries, symlinks and unsafe paths are not imported. Actual page files always receive generated names (`0001.img`, …), ordered naturally (`2` before `10`). No document URLs are fetched. AVIF has not been implemented; do not claim parity on it.
- PDF uses Android's built-in `PdfRenderer` over the private seekable spool, writes bounded JPEG pages, then closes the renderer, FD, page and bitmap. Password-protected documents are not opened. A desktop host without this service reports PDF as unsupported. Host PDF tests exercise the reader/renderer boundary and rollback, not the Android system renderer.
- Ceilings: 1.5 GiB input, 20,000 scanned ZIP entries, 2,000 pages, 40 MiB/page, 1.5 GiB page data, 48 million source pixels with an additional 96 MiB image-decoder budget. Failure discards current staging rather than changing another import.

## Original version-2 backups

Accept only a user-selected JSON of at most 8 MiB with envelope `{ "app": "tush", "version": 2, "state": ... }`. Selection opens a preview; it makes no writes. Applying merges portable **library/shelves, progress, read chapter IDs, bookmarks and notes** for the three source adapters available in this Rust baseline. The merge is intentionally non-destructive: incoming deletion timestamps suppress older rows in the same backup; they never erase current device data. A newer current progress/notes entry wins, and direction is re-evaluated at confirmation. Source URLs in untrusted metadata are not copied (in particular, cover URLs). Account/session data, app-private paths, imported pages, and downloaded bytes are not restored from JSON. Settings, stats, history as a separate feed, per-title preferences and missing source IDs are not restored; keep the original file. History metadata may provide a title for a saved progress record. This is not account/cloud synchronization or a device-image backup.

## Export (after explicit confirmation)

**Ещё → Экспорт резервной копии** previews which portable records are included, including the text of notes. Cancel does not create a file. Confirmation writes a fresh v2 JSON containing the compatible records only; account/session data, download/import paths, images, and app settings are excluded. A position is exported to page precision. The desktop path must be an existing chosen directory, and an existing destination file is never overwritten. On Android 10+, export inserts a *new* scoped MediaStore Downloads entry and publishes it only after writing it. On Android 8–9, smaller JSON payloads open the system share chooser instead; the user selects a recipient, and a chooser launch does not prove a file was saved. No test sends the JSON to any external app.

## Reproducible checks (no APK)

```sh
cargo test --locked --offline --manifest-path local-import/Cargo.toml --features android-documents
cargo clippy --locked --offline --manifest-path local-import/Cargo.toml --all-targets --features android-documents -- -D warnings
cargo test --locked --offline -p tush --lib
# Optional independent cross-version check. Only a pinned, unmodified original at 50f9cda matches the digest.
SCROLL_REFERENCE_JS=/path/to/original/scroll/assets/www/app.js cargo test --locked --offline -p tush --lib backup_export::tests::original_js_reader_accepts_rust_export -- --ignored --exact
```

To check the finished APK on the Redmi: cold-open a locally owned book, open an image in a running instance, import a regular two-page PDF from a document provider and a CBZ containing `2.png`/`10.png`, close and reopen in airplane mode, verify page order, resume and clean cancellation. Try a corrupted PDF and a version-2 JSON: Cancel must preserve the library; Apply must retain a newer local position and not duplicate an existing bookmark. Test PDF from a provider returning a pipe. These are **device checks still to run**, not recorded results.

## Scope still open from the original

Original Java/JS provides eight multi-source adapters, the Rust baseline three (Senkuro, MangaDex, MangaLib). ReManga, Comick and the three Madara catalogs, library update badges, full download scheduling, complete reading analytics, production cloud-account/real-device verification, in-app file picker, and on-device gesture/key and PDF checks are distinct items, not implied by the local reading and backup work. Do not equate opening an Android intent with all five source adapters or with a complete port. Keep upstream access restrictions intact.

**Cloud**: authenticated access is explicit, never on launch. See PORT_STATUS.md and CLOUD-MERGE.md for scope binding, preview, CAS, and the host-only acceptance boundary. The release builder should verify sign-in with a dedicated test account and a correctly RLS-protected project before enabling it in a real environment. Never bundle a service-role key.

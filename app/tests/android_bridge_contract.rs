//! Compile-time contract: do not contact Android or create a JavaVM during host tests.
#[allow(dead_code)]
#[path = "../src/import_android.rs"]
mod import_android;
#[path = "../src/jni_bridge.rs"]
mod jni_bridge;

#[test]
fn picker_and_volume_entrypoints_are_shipped() {
    // Accept the exact argument/result shape used by the app. In particular these
    // names must exist in the actual Android dependency, not just host stubs.
    let vol = tush_local_import::android::take_reader_turn;
    let doc = tush_local_import::android::document_from_file;
    let vol: unsafe fn(_, _, bool) -> Option<i32> = vol;
    let doc: unsafe fn(_, String, std::fs::File) -> Result<tush_local_import::android::IncomingDocument, String> = doc;
    let _ = (vol, doc);
}

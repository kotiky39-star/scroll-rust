//! Read a single document explicitly shared/opened by the user. Never converts a
//! content URI to a filesystem path. The permission is held for only the open FD.
pub use tush_local_import::android::IncomingDocument;
pub fn take_launch_document(app: &slint::android::AndroidApp) -> Result<Option<IncomingDocument>, String> {
    // SAFETY: android-activity owns both the VM and global Activity reference for
    // this borrow; the library adopts only the independent read-only file descriptor.
    unsafe { tush_local_import::android::take_intent(app.vm_as_ptr().cast(), app.activity_as_ptr().cast()) }
}

pub fn stream_volume(app: &slint::android::AndroidApp, set_to: Option<i32>) -> Option<i32> {
    // SAFETY: как take_launch_document.
    unsafe {
        tush_local_import::android::stream_volume(
            app.vm_as_ptr().cast(),
            app.activity_as_ptr().cast(),
            set_to,
        )
    }
}

pub fn document_from_file(
    app: &slint::android::AndroidApp,
    name: String,
    path: &std::path::Path,
) -> Result<IncomingDocument, String> {
    // SAFETY: как take_launch_document.
    unsafe {
        tush_local_import::android::document_from_file(
            app.vm_as_ptr().cast(),
            name,
            path,
        )
    }
}

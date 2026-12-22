//! Read a single document explicitly shared/opened by the user. Never converts a
//! content URI to a filesystem path. The permission is held for only the open FD.
pub use tush_local_import::android::IncomingDocument;
pub fn take_launch_document(app: &slint::android::AndroidApp) -> Result<Option<IncomingDocument>, String> {
    // SAFETY: android-activity owns both the VM and global Activity reference for
    // this borrow; the library adopts only the independent read-only file descriptor.
    unsafe { tush_local_import::android::take_intent(app.vm_as_ptr().cast(), app.activity_as_ptr().cast()) }
}

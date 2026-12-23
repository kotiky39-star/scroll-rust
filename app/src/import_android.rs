//! Read a single document explicitly shared/opened by the user. Never converts a
//! content URI to a filesystem path. The permission is held for only the open FD.
pub use tush_local_import::android::IncomingDocument;
/// # Safety
/// Both pointers must belong to this process's JavaVM; the Activity reference
/// remains live for the duration of a borrow of the handle.
pub(crate) unsafe trait ActivityHandles {
    fn vm_as_ptr(&self) -> *mut std::ffi::c_void;
    fn activity_as_ptr(&self) -> *mut std::ffi::c_void;
}

#[cfg(target_os = "android")]
// SAFETY: android-activity owns these two handles for the life of AndroidApp.
unsafe impl ActivityHandles for slint::android::AndroidApp {
    fn vm_as_ptr(&self) -> *mut std::ffi::c_void { self.vm_as_ptr() }
    fn activity_as_ptr(&self) -> *mut std::ffi::c_void { self.activity_as_ptr() }
}

pub fn take_launch_document(app: &impl ActivityHandles) -> Result<Option<IncomingDocument>, String> {
    // SAFETY: android-activity owns both the VM and global Activity reference for
    // this borrow; the library adopts only the independent read-only file descriptor.
    unsafe { tush_local_import::android::take_intent(app.vm_as_ptr().cast(), app.activity_as_ptr().cast()) }
}

pub fn take_reader_turn(app: &impl ActivityHandles, enabled: bool) -> Option<i32> {
    // SAFETY: как take_launch_document.
    unsafe {
        tush_local_import::android::take_reader_turn(
            app.vm_as_ptr().cast(),
            app.activity_as_ptr().cast(),
            enabled,
        )
    }
}

pub fn document_from_file(
    app: &impl ActivityHandles,
    name: String,
    file: std::fs::File,
) -> Result<IncomingDocument, String> {
    // SAFETY: как take_launch_document.
    unsafe {
        tush_local_import::android::document_from_file(
            app.vm_as_ptr().cast(),
            name,
            file,
        )
    }
}

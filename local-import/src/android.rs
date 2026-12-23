//! Android platform services via JNI, without Java project code. Read only
//! documents explicitly granted by a VIEW/SEND intent; no storage permission.
use super::{import_reader_with_pdf, ImportError, ImportedBook, PageSink};
use jni::{
    objects::{JObject, JString, JValue},
    JNIEnv, JavaVM,
};
use std::{fs::File, os::fd::FromRawFd, path::Path};

pub struct IncomingDocument {
    name: String,
    source: File,
    json_mime: bool,
    vm: JavaVM,
}
impl IncomingDocument {
    pub fn is_backup(&self) -> bool {
        self.name.to_ascii_lowercase().ends_with(".json") || self.json_mime
    }
    pub fn read_backup(mut self) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        super::copy_bounded(&mut self.source, &mut bytes, 8 * 1024 * 1024)
            .map_err(|e| e.to_string())?;
        Ok(bytes)
    }
    pub fn import(self, root: &Path) -> Result<ImportedBook, String> {
        let Self {
            name, source, vm, ..
        } = self;
        import_reader_with_pdf(root, &name, source, |path, out| {
            render_android(&vm, path, out)
        })
        .map_err(|e| e.to_string())
    }
}
/// Construct a document from an already-open, private copy made by the system picker.
/// No URI is resolved here and no user-provided name is used as a path.
///
/// # Safety
/// `raw_vm` must denote this process's live Android JavaVM.
pub unsafe fn document_from_file(
    raw_vm: *mut jni::sys::JavaVM,
    name: String,
    source: File,
) -> Result<IncomingDocument, String> {
    let vm = unsafe { JavaVM::from_raw(raw_vm) }.map_err(|_| "Нет Android VM".to_string())?;
    Ok(IncomingDocument { name, source, json_mime: false, vm })
}

/// Poll actual hardware-key actions captured by ScrollActivity, not the global
/// media volume. No AudioManager writes and no silent changes to other apps.
///
/// # Safety
/// Both handles must belong to this process and stay live for the call.
pub unsafe fn take_reader_turn(
    raw_vm: *mut jni::sys::JavaVM,
    raw_activity: jni::sys::jobject,
    enabled: bool,
) -> Option<i32> {
    let vm = unsafe { JavaVM::from_raw(raw_vm) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    let result = env.with_local_frame(4, |env| -> jni::errors::Result<i32> {
        let raw = env.get_raw();
        let local = unsafe { (**raw).NewLocalRef.unwrap()(raw, raw_activity) };
        if local.is_null() { return Ok(0); }
        let activity = unsafe { JObject::from_raw(local) };
        env.call_method(activity, "takeReaderTurn", "(Z)I", &[JValue::Bool(u8::from(enabled))])?.i()
    });
    if result.is_err() { let _ = env.exception_clear(); }
    result.ok()
}

fn jstring(env: &mut JNIEnv<'_>, s: JObject<'_>) -> jni::errors::Result<String> {
    if s.is_null() {
        return Ok(String::new());
    }
    Ok(env.get_string(&JString::from(s))?.into())
}
fn close(env: &mut JNIEnv<'_>, obj: &JObject<'_>) {
    let _ = env.exception_clear();
    if !obj.is_null() {
        let _ = env.call_method(obj, "close", "()V", &[]);
    }
    let _ = env.exception_clear();
}

/// # Safety
/// `raw_vm` is the current process VM; `raw_activity` is a valid borrowed JNI
/// global reference for the duration of this function, supplied by AndroidApp.
pub unsafe fn take_intent(
    raw_vm: *mut jni::sys::JavaVM,
    raw_activity: jni::sys::jobject,
) -> Result<Option<IncomingDocument>, String> {
    let vm = unsafe { JavaVM::from_raw(raw_vm) }.map_err(|_| "Нет Android VM".to_string())?;
    let input = {
        let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
        // NewLocalRef: do not take ownership of android-activity's global reference.
        let raw_env = env.get_raw();
        let local = unsafe { (**raw_env).NewLocalRef.unwrap()(raw_env, raw_activity) };
        if local.is_null() {
            return Err("Нет Android Activity".into());
        }
        let activity = unsafe { JObject::from_raw(local) };
        let res = env.with_local_frame(
            40,
            |env| -> jni::errors::Result<Option<(String, File, bool)>> {
                let intent = env
                    .call_method(&activity, "getIntent", "()Landroid/content/Intent;", &[])?
                    .l()?;
                if intent.is_null() {
                    return Ok(None);
                }
                let a = env
                    .call_method(&intent, "getAction", "()Ljava/lang/String;", &[])?
                    .l()?;
                let action = jstring(env, a)?;
                let uri = match action.as_str() {
                    "android.intent.action.VIEW" => env
                        .call_method(&intent, "getData", "()Landroid/net/Uri;", &[])?
                        .l()?,
                    "android.intent.action.SEND" => {
                        let key = env.new_string("android.intent.extra.STREAM")?;
                        env.call_method(
                            &intent,
                            "getParcelableExtra",
                            "(Ljava/lang/String;)Landroid/os/Parcelable;",
                            &[JValue::Object(&key)],
                        )?
                        .l()?
                    }
                    _ => return Ok(None),
                };
                if uri.is_null() || !env.is_instance_of(&uri, "android/net/Uri")? {
                    return Ok(None);
                }
                let sch = env
                    .call_method(&uri, "getScheme", "()Ljava/lang/String;", &[])?
                    .l()?;
                if jstring(env, sch)? != "content" {
                    return Ok(None);
                }
                // Require a caller-granted read capability for this delivery; never use
                // our application's ambient access to open an arbitrary incoming URI.
                let flags = env.call_method(&intent, "getFlags", "()I", &[])?.i()?;
                if flags & 1 == 0 {
                    return Err(jni::errors::Error::NullPtr("missing read grant"));
                }
                let mime = env
                    .call_method(&intent, "getType", "()Ljava/lang/String;", &[])?
                    .l()?;
                let json_mime = jstring(env, mime)?.eq_ignore_ascii_case("application/json");
                let resolver = env
                    .call_method(
                        &activity,
                        "getContentResolver",
                        "()Landroid/content/ContentResolver;",
                        &[],
                    )?
                    .l()?;
                let name = display_name(env, &resolver, &uri).unwrap_or_else(|_| {
                    let _ = env.exception_clear();
                    "Импорт".into()
                });
                let mode = env.new_string("r")?;
                let pfd = env
                    .call_method(
                        &resolver,
                        "openFileDescriptor",
                        "(Landroid/net/Uri;Ljava/lang/String;)Landroid/os/ParcelFileDescriptor;",
                        &[JValue::Object(&uri), JValue::Object(&mode)],
                    )?
                    .l()?;
                if pfd.is_null() {
                    return Err(jni::errors::Error::NullPtr("openFileDescriptor"));
                }
                let fd = env
                    .call_method(&pfd, "detachFd", "()I", &[])
                    .and_then(|v| v.i());
                close(env, &pfd);
                let fd = fd?;
                if fd < 0 {
                    return Err(jni::errors::Error::NullPtr("detachFd"));
                }
                let file = unsafe { File::from_raw_fd(fd) };
                // Android may recreate the Activity on configuration changes; a consumed
                // launch intent must not cause duplicate imports when the app is resumed.
                let empty = env.new_object("android/content/Intent", "()V", &[])?;
                env.call_method(
                    &activity,
                    "setIntent",
                    "(Landroid/content/Intent;)V",
                    &[JValue::Object(&empty)],
                )?;
                Ok(Some((name, file, json_mime)))
            },
        );
        let _ = env.delete_local_ref(activity);
        if res.is_err() {
            let _ = env.exception_clear();
        }
        res.map_err(|_| "Android не дал прочитать выбранный документ".to_string())?
    };
    Ok(input.map(|(name, source, json_mime)| IncomingDocument {
        name,
        source,
        vm,
        json_mime,
    }))
}
fn display_name(
    env: &mut JNIEnv<'_>,
    resolver: &JObject<'_>,
    uri: &JObject<'_>,
) -> jni::errors::Result<String> {
    let name = env.new_string("_display_name")?;
    let fields = env.new_object_array(1, "java/lang/String", &name)?;
    let nil = JObject::null();
    let c=env.call_method(resolver,"query","(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Ljava/lang/String;)Landroid/database/Cursor;",&[JValue::Object(uri),JValue::Object(&fields),JValue::Object(&nil),JValue::Object(&nil),JValue::Object(&nil)])?.l()?;
    if c.is_null() {
        return Ok("Импорт".into());
    }
    let result = (|| {
        if !env.call_method(&c, "moveToFirst", "()Z", &[])?.z()? {
            return Ok("Импорт".into());
        }
        let s = env
            .call_method(&c, "getString", "(I)Ljava/lang/String;", &[JValue::Int(0)])?
            .l()?;
        jstring(env, s)
    })();
    close(env, &c);
    result
}
type AndroidResult<T> = Result<T, ImportError>;

impl From<jni::errors::Error> for ImportError {
    fn from(_: jni::errors::Error) -> Self {
        ImportError::Renderer("Android не смог прочитать или отрисовать документ".into())
    }
}

/// Propagate close errors after success and retain the original failure on error.
/// Clear a pending Java exception before making the cleanup call.
fn finish_resource<T>(
    env: &mut JNIEnv<'_>,
    obj: &JObject<'_>,
    method: &str,
    result: AndroidResult<T>,
) -> AndroidResult<T> {
    if result.is_err() {
        let _ = env.exception_clear();
    }
    let cleanup = env
        .call_method(obj, method, "()V", &[])
        .map(|_| ())
        .map_err(ImportError::from);
    if cleanup.is_err() {
        let _ = env.exception_clear();
    }
    result.and_then(|v| cleanup.map(|_| v))
}

fn save_jpeg(env: &mut JNIEnv<'_>, bitmap: &JObject<'_>, path: &Path) -> AndroidResult<()> {
    let filename = env.new_string(path.to_string_lossy())?;
    let stream = env.new_object(
        "java/io/FileOutputStream",
        "(Ljava/lang/String;)V",
        &[JValue::Object(&filename)],
    )?;
    let result = (|| {
        let format = env
            .get_static_field(
                "android/graphics/Bitmap$CompressFormat",
                "JPEG",
                "Landroid/graphics/Bitmap$CompressFormat;",
            )?
            .l()?;
        let ok = env
            .call_method(
                bitmap,
                "compress",
                "(Landroid/graphics/Bitmap$CompressFormat;ILjava/io/OutputStream;)Z",
                &[
                    JValue::Object(&format),
                    JValue::Int(85),
                    JValue::Object(&stream),
                ],
            )?
            .z()?;
        if !ok {
            return Err(ImportError::Renderer(
                "Android не сохранил страницу PDF".into(),
            ));
        }
        Ok(())
    })();
    finish_resource(env, &stream, "close", result)
}

fn draw_page(
    env: &mut JNIEnv<'_>,
    page: &JObject<'_>,
    out: &mut PageSink<'_>,
) -> AndroidResult<()> {
    let width = env.call_method(page, "getWidth", "()I", &[])?.i()?;
    let height = env.call_method(page, "getHeight", "()I", &[])?.i()?;
    if width <= 0 || height <= 0 {
        return Err(ImportError::Format("Некорректный размер страницы PDF"));
    }
    let scale = (1080.0 / f64::from(width)).min(4096.0 / f64::from(height));
    let w = ((f64::from(width) * scale).round() as i32).max(1);
    let h = ((f64::from(height) * scale).round() as i32).max(1);
    let config = env
        .get_static_field(
            "android/graphics/Bitmap$Config",
            "ARGB_8888",
            "Landroid/graphics/Bitmap$Config;",
        )?
        .l()?;
    let bitmap = env
        .call_static_method(
            "android/graphics/Bitmap",
            "createBitmap",
            "(IILandroid/graphics/Bitmap$Config;)Landroid/graphics/Bitmap;",
            &[JValue::Int(w), JValue::Int(h), JValue::Object(&config)],
        )?
        .l()?;
    let result = (|| {
        let nil = JObject::null();
        env.call_method(&bitmap, "eraseColor", "(I)V", &[JValue::Int(-1)])?;
        env.call_method(
            page,
            "render",
            "(Landroid/graphics/Bitmap;Landroid/graphics/Rect;Landroid/graphics/Matrix;I)V",
            &[
                JValue::Object(&bitmap),
                JValue::Object(&nil),
                JValue::Object(&nil),
                JValue::Int(1),
            ],
        )?;
        let tmp = tempfile::Builder::new()
            .prefix(".pdf-page-")
            .tempfile_in(out.dir)?;
        save_jpeg(env, &bitmap, tmp.path())?;
        if !out.add_image(tmp.reopen()?)? {
            return Err(ImportError::Format("PDF содержит нечитаемую страницу"));
        }
        Ok(())
    })();
    finish_resource(env, &bitmap, "recycle", result)
}

fn render_pages(
    env: &mut JNIEnv<'_>,
    renderer: &JObject<'_>,
    out: &mut PageSink<'_>,
) -> AndroidResult<()> {
    let count = env.call_method(renderer, "getPageCount", "()I", &[])?.i()?;
    if count <= 0 {
        return Err(ImportError::Format("PDF не содержит страниц"));
    }
    if count as usize > super::MAX_PAGES {
        return Err(ImportError::Limit("В PDF больше 2000 страниц"));
    }
    for i in 0..count {
        env.with_local_frame(24, |env| -> AndroidResult<()> {
            let page = env
                .call_method(
                    renderer,
                    "openPage",
                    "(I)Landroid/graphics/pdf/PdfRenderer$Page;",
                    &[JValue::Int(i)],
                )?
                .l()?;
            let result = draw_page(env, &page, out);
            finish_resource(env, &page, "close", result)
        })?;
    }
    Ok(())
}

fn render_android(vm: &JavaVM, path: &Path, out: &mut PageSink<'_>) -> AndroidResult<()> {
    let mut env = vm.attach_current_thread()?;
    let result = env.with_local_frame(24, |env| -> AndroidResult<()> {
        let path = env.new_string(path.to_string_lossy())?;
        let file = env.new_object(
            "java/io/File",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&path)],
        )?;
        // ParcelFileDescriptor.MODE_READ_ONLY, only for our private, seekable spool.
        let fd = env
            .call_static_method(
                "android/os/ParcelFileDescriptor",
                "open",
                "(Ljava/io/File;I)Landroid/os/ParcelFileDescriptor;",
                &[JValue::Object(&file), JValue::Int(0x10000000)],
            )?
            .l()?;
        let renderer = match env.new_object(
            "android/graphics/pdf/PdfRenderer",
            "(Landroid/os/ParcelFileDescriptor;)V",
            &[JValue::Object(&fd)],
        ) {
            Ok(r) => r,
            Err(_) => {
                close(env, &fd);
                return Err(ImportError::Format(
                    "Android не открыл закрытый или повреждённый PDF",
                ));
            }
        };
        // After successful construction the renderer owns fd.
        let result = render_pages(env, &renderer, out);
        finish_resource(env, &renderer, "close", result)
    });
    if result.is_err() {
        let _ = env.exception_clear();
    }
    result
}

/// Save a *user-confirmed* JSON backup. This routine makes no network requests.
/// On modern Android, a new scoped-Downloads entry is marked pending while it
/// is being written and removed on failure. No existing file is opened.
///
/// # Safety
/// AndroidApp must keep its VM and borrowed Activity global reference valid until
/// this function returns. No references are retained across this call.
pub unsafe fn export_confirmed(
    raw_vm: *mut jni::sys::JavaVM,
    raw_activity: jni::sys::jobject,
    name: &str,
    bytes: &[u8],
) -> Result<String, String> {
    if !valid_export_filename(name) || bytes.len() > 8 * 1024 * 1024 || bytes.is_empty() {
        return Err("Некорректное имя или размер резервной копии".into());
    }
    let vm = unsafe { JavaVM::from_raw(raw_vm) }.map_err(|_| "Нет Android VM".to_string())?;
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
    let raw = env.get_raw();
    let local = unsafe { (**raw).NewLocalRef.unwrap()(raw, raw_activity) };
    if local.is_null() {
        return Err("Нет Android Activity".into());
    }
    let activity = unsafe { JObject::from_raw(local) };
    let result = env.with_local_frame(40, |env| -> AndroidResult<String> {
        let sdk = env
            .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?
            .i()?;
        if sdk >= 29 {
            save_download(env, &activity, name, bytes)
        } else {
            share_legacy(env, &activity, bytes)
        }
    });
    let _ = env.delete_local_ref(activity);
    if result.is_err() {
        let _ = env.exception_clear();
    }
    result.map_err(|e| e.to_string())
}
fn valid_export_filename(name: &str) -> bool {
    name.strip_prefix("tush-backup-")
        .and_then(|s| s.strip_suffix(".json"))
        .is_some_and(|s| !s.is_empty() && s.len() <= 20 && s.bytes().all(|v| v.is_ascii_digit()))
}
fn put_string(
    env: &mut JNIEnv<'_>,
    values: &JObject<'_>,
    key: &str,
    val: &str,
) -> AndroidResult<()> {
    let key = env.new_string(key)?;
    let val = env.new_string(val)?;
    env.call_method(
        values,
        "put",
        "(Ljava/lang/String;Ljava/lang/String;)V",
        &[JValue::Object(&key), JValue::Object(&val)],
    )?;
    Ok(())
}
fn put_int(env: &mut JNIEnv<'_>, values: &JObject<'_>, key: &str, val: i32) -> AndroidResult<()> {
    let key = env.new_string(key)?;
    let number = env
        .call_static_method(
            "java/lang/Integer",
            "valueOf",
            "(I)Ljava/lang/Integer;",
            &[JValue::Int(val)],
        )?
        .l()?;
    env.call_method(
        values,
        "put",
        "(Ljava/lang/String;Ljava/lang/Integer;)V",
        &[JValue::Object(&key), JValue::Object(&number)],
    )?;
    Ok(())
}
fn save_download(
    env: &mut JNIEnv<'_>,
    activity: &JObject<'_>,
    name: &str,
    bytes: &[u8],
) -> AndroidResult<String> {
    let resolver = env
        .call_method(
            activity,
            "getContentResolver",
            "()Landroid/content/ContentResolver;",
            &[],
        )?
        .l()?;
    let table = env
        .get_static_field(
            "android/provider/MediaStore$Downloads",
            "EXTERNAL_CONTENT_URI",
            "Landroid/net/Uri;",
        )?
        .l()?;
    let values = env.new_object("android/content/ContentValues", "()V", &[])?;
    put_string(env, &values, "_display_name", name)?;
    put_string(env, &values, "mime_type", "application/json")?;
    put_string(env, &values, "relative_path", "Download/")?;
    put_int(env, &values, "is_pending", 1)?;
    let uri = env
        .call_method(
            &resolver,
            "insert",
            "(Landroid/net/Uri;Landroid/content/ContentValues;)Landroid/net/Uri;",
            &[JValue::Object(&table), JValue::Object(&values)],
        )?
        .l()?;
    if uri.is_null() {
        return Err(ImportError::Format(
            "Android не создал новый файл в Загрузках",
        ));
    }
    let result = (|| -> AndroidResult<String> {
        let mode = env.new_string("w")?;
        let fd = env
            .call_method(
                &resolver,
                "openFileDescriptor",
                "(Landroid/net/Uri;Ljava/lang/String;)Landroid/os/ParcelFileDescriptor;",
                &[JValue::Object(&uri), JValue::Object(&mode)],
            )?
            .l()?;
        if fd.is_null() {
            return Err(ImportError::Format("Не удалось записать файл в Загрузки"));
        }
        let number = env
            .call_method(&fd, "detachFd", "()I", &[])
            .and_then(|v| v.i());
        close(env, &fd);
        let number = number?;
        if number < 0 {
            return Err(ImportError::Format(
                "Android не открыл новый файл на запись",
            ));
        }
        // SAFETY: detachFd transferred one owned file descriptor, scoped to this row.
        {
            use std::io::Write;
            let mut file = unsafe { File::from_raw_fd(number) };
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        let actual = display_name(env, &resolver, &uri)
            .ok()
            .filter(|s| !s.is_empty() && s != "Импорт");
        let _ = env.exception_clear();
        let done = env.new_object("android/content/ContentValues", "()V", &[])?;
        put_int(env, &done, "is_pending", 0)?;
        let nil = JObject::null();
        let count=env.call_method(&resolver,"update","(Landroid/net/Uri;Landroid/content/ContentValues;Ljava/lang/String;[Ljava/lang/String;)I",&[JValue::Object(&uri),JValue::Object(&done),JValue::Object(&nil),JValue::Object(&nil)])?.i()?;
        if count != 1 {
            return Err(ImportError::Format("Android не завершил сохранение копии"));
        }
        Ok(match actual {
            Some(n) => format!("Сохранено в Загрузки: {n}"),
            None => "Резервная копия сохранена в Загрузки".into(),
        })
    })();
    if result.is_err() {
        let _ = env.exception_clear();
        let nil = JObject::null();
        let _ = env.call_method(
            &resolver,
            "delete",
            "(Landroid/net/Uri;Ljava/lang/String;[Ljava/lang/String;)I",
            &[
                JValue::Object(&uri),
                JValue::Object(&nil),
                JValue::Object(&nil),
            ],
        );
        let _ = env.exception_clear();
    }
    result
}
fn share_legacy(
    env: &mut JNIEnv<'_>,
    activity: &JObject<'_>,
    bytes: &[u8],
) -> AndroidResult<String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| ImportError::Format("Некорректная кодировка резервной копии"))?;
    // A chooser nests the text extra in another Intent and Binder has a shared
    // transaction buffer. Reject large payloads instead of silently truncating them.
    if text.encode_utf16().count() > 120_000 {
        return Err(ImportError::Limit(
            "На Android 8–9 копия слишком велика для системного меню «Поделиться»",
        ));
    }
    let send = env.new_string("android.intent.action.SEND")?;
    let intent = env.new_object(
        "android/content/Intent",
        "(Ljava/lang/String;)V",
        &[JValue::Object(&send)],
    )?;
    let mime = env.new_string("text/plain")?;
    env.call_method(
        &intent,
        "setType",
        "(Ljava/lang/String;)Landroid/content/Intent;",
        &[JValue::Object(&mime)],
    )?;
    let key = env.new_string("android.intent.extra.TEXT")?;
    let content = env.new_string(text)?;
    env.call_method(
        &intent,
        "putExtra",
        "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
        &[JValue::Object(&key), JValue::Object(&content)],
    )?;
    let label = env.new_string("Резервная копия Туши")?;
    let chooser = env
        .call_static_method(
            "android/content/Intent",
            "createChooser",
            "(Landroid/content/Intent;Ljava/lang/CharSequence;)Landroid/content/Intent;",
            &[JValue::Object(&intent), JValue::Object(&label)],
        )?
        .l()?;
    env.call_method(
        activity,
        "startActivity",
        "(Landroid/content/Intent;)V",
        &[JValue::Object(&chooser)],
    )?;
    Ok("Открыто меню «Поделиться». Получателя выбираешь ты.".into())
}
#[cfg(test)]
mod export_tests {
    #[test]
    fn only_generated_export_names_are_accepted() {
        for valid in ["tush-backup-0.json", "tush-backup-1840000000000.json"] {
            assert!(super::valid_export_filename(valid))
        }
        for bad in [
            "../existing.json",
            "tush-backup-1.json/../a",
            "tush-backup-.json",
            "tush-backup-+12.json",
            "else.json",
        ] {
            assert!(!super::valid_export_filename(bad))
        }
    }
}

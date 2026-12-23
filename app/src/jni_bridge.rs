//! JNI-мост к Java Updater (PackageInstaller, «Поделиться», пикер файла),
//! как в Orbit.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn call_updater(
    vm_ptr: *mut jni::sys::JavaVM,
    activity_ptr: jni::sys::jobject,
    method: &str,
    args: &[&str],
) -> Result<String, String> {
    use jni::objects::{JClassLoader, JObject, JValue};
    use jni::refs::Global;
    let vm = unsafe { jni::JavaVM::from_raw(vm_ptr) };
    let method = method.to_string();
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    vm.attach_current_thread(|env| -> jni::errors::Result<String> {
        let activity = unsafe { env.as_cast_raw::<Global<JObject>>(&activity_ptr)? };
        let obj = env
            .call_method(
                &*activity,
                jni::jni_str!("getClassLoader"),
                jni::jni_sig!("()Ljava/lang/ClassLoader;"),
                &[],
            )?
            .l()?;
        let loader = env.cast_local::<JClassLoader>(obj)?;
        let class = jni::refs::LoaderContext::Loader(&loader).load_class(
            env,
            jni::jni_str!("com.maxim.tush.rust.Updater"),
            false,
        )?;
        let strings: Vec<_> = args
            .iter()
            .map(|a| env.new_string(a))
            .collect::<Result<_, _>>()?;
        let mut values: Vec<JValue> = vec![JValue::Object(&activity)];
        for value in &strings {
            values.push(JValue::Object(value));
        }
        // Имена методов и сигнатуры — только литералы этого модуля.
        let returned = match method.as_str() {
            "install" => env.call_static_method(
                &class,
                jni::jni_str!("install"),
                jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)V"),
                &values,
            )?,
            "share" => env.call_static_method(
                &class,
                jni::jni_str!("share"),
                jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;)V"),
                &values,
            )?,
            "notifyNew" => env.call_static_method(
                &class,
                jni::jni_str!("notifyNew"),
                jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V"),
                &values,
            )?,
            "updateWidget" => env.call_static_method(
                &class,
                jni::jni_str!("updateWidget"),
                jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;)V"),
                &values,
            )?,
            "requestNotifications" => env.call_static_method(
                &class,
                jni::jni_str!("requestNotifications"),
                jni::jni_sig!("(Landroid/app/Activity;)V"),
                &values,
            )?,
            "networkType" => env.call_static_method(
                &class,
                jni::jni_str!("networkType"),
                jni::jni_sig!("(Landroid/app/Activity;)Ljava/lang/String;"),
                &values,
            )?,
            _ => env.call_static_method(
                &class,
                jni::jni_str!("pickFile"),
                jni::jni_sig!("(Landroid/app/Activity;)V"),
                &values,
            )?,
        };
        match returned {
            jni::objects::JValueOwned::Object(obj) if !obj.is_null() => {
                let text = env.cast_local::<jni::objects::JString>(obj)?;
                Ok(text.to_string())
            }
            _ => Ok(String::new()),
        }
    })
    .map_err(|e| format!("Не удалось выполнить действие Android: {e}"))
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub unsafe fn install(
    vm_ptr: *mut jni::sys::JavaVM,
    activity_ptr: jni::sys::jobject,
    path: &str,
) -> Result<(), String> {
    call_updater(vm_ptr, activity_ptr, "install", &[path]).map(|_| ())
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub unsafe fn share(
    vm_ptr: *mut jni::sys::JavaVM,
    activity_ptr: jni::sys::jobject,
    title: &str,
    text: &str,
) -> Result<(), String> {
    call_updater(vm_ptr, activity_ptr, "share", &[title, text]).map(|_| ())
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub unsafe fn pick_file(
    vm_ptr: *mut jni::sys::JavaVM,
    activity_ptr: jni::sys::jobject,
) -> Result<(), String> {
    call_updater(vm_ptr, activity_ptr, "pickFile", &[]).map(|_| ())
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub unsafe fn network_type(
    vm_ptr: *mut jni::sys::JavaVM,
    activity_ptr: jni::sys::jobject,
) -> Result<String, String> {
    call_updater(vm_ptr, activity_ptr, "networkType", &[])
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub unsafe fn notify_new(
    vm_ptr: *mut jni::sys::JavaVM,
    activity_ptr: jni::sys::jobject,
    title: &str,
    text: &str,
    id: &str,
) -> Result<(), String> {
    call_updater(vm_ptr, activity_ptr, "notifyNew", &[title, text, id]).map(|_| ())
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub unsafe fn request_notifications(
    vm_ptr: *mut jni::sys::JavaVM,
    activity_ptr: jni::sys::jobject,
) -> Result<(), String> {
    call_updater(vm_ptr, activity_ptr, "requestNotifications", &[]).map(|_| ())
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub unsafe fn update_widget(
    vm_ptr: *mut jni::sys::JavaVM,
    activity_ptr: jni::sys::jobject,
    title: &str,
    sub: &str,
) -> Result<(), String> {
    call_updater(vm_ptr, activity_ptr, "updateWidget", &[title, sub]).map(|_| ())
}

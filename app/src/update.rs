//! Обновление через само приложение: манифест и APK в канале владельца сборки
//! (scroll-update.json и scroll.apk, доступ по ссылке anyone/reader).
//! Кнопка в «Ещё»: проверить -> скачать -> PackageInstaller (Java-мост).

use serde::Deserialize;
use std::io::{Read, Write};
use std::path::PathBuf;

pub const VERSION_CODE: i64 = 8;
pub const VERSION_NAME: &str = "0.7.1";
/// Optional owner-configured public release manifest. Never contact an implicit account.
const MANIFEST_URL: Option<&str> = option_env!("SCROLL_UPDATE_MANIFEST_URL");
const MAX_APK_BYTES: u64 = 200 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize)]
pub struct Release {
    #[serde(rename = "versionCode")]
    pub version_code: i64,
    #[serde(rename = "versionName")]
    pub version_name: String,
    #[serde(rename = "apkUrl")]
    pub apk_url: String,
    #[serde(default)]
    pub notes: String,
    /// Обязательный SHA-256 скачиваемого APK (hex); несовпадение
    /// останавливает установку до PackageInstaller.
    #[serde(default)]
    pub sha256: String,
}

const MIN_APK_BYTES: u64 = 1024 * 1024;

fn expected_digest(text: &str) -> Result<[u8; 32], String> {
    let v = text.trim().as_bytes();
    if v.len() != 64 || !v.iter().all(u8::is_ascii_hexdigit) {
        return Err("Манифест не содержит корректную контрольную сумму обновления.".into());
    }
    let mut out = [0; 32];
    for (i, pair) in v.chunks_exact(2).enumerate() {
        let digit = |b: u8| (b as char).to_digit(16).unwrap() as u8;
        out[i] = (digit(pair[0]) << 4) | digit(pair[1]);
    }
    Ok(out)
}

fn drive_host_ok(s: &str) -> bool {
    let Ok(url) = url::Url::parse(s) else { return false };
    if url.scheme() != "https" || url.port().is_some() || !url.username().is_empty()
        || url.password().is_some() { return false; }
    url.host_str().is_some_and(|host| matches!(host,
        "drive.usercontent.google.com" | "drive.google.com" | "docs.google.com")
        || host.ends_with(".googleusercontent.com"))
}

fn get_drive(s: &str) -> Result<ureq::Response, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(10))
        .timeout_read(std::time::Duration::from_secs(60))
        .redirects(0).build();
    let mut url = url::Url::parse(s).map_err(|_| "Некорректная ссылка обновления")?;
    for _ in 0..=5 {
        // Check before every request, not after following a redirect.
        if !drive_host_ok(url.as_str()) { return Err("Ссылка обновления не на Google Drive".into()); }
        let r = agent.get(url.as_str()).call().map_err(|e| format!("Сервис обновления недоступен: {e}"))?;
        match r.status() {
            200 => return Ok(r),
            301 | 302 | 303 | 307 | 308 => {
                let next = r.header("Location").ok_or("Некорректное перенаправление")?;
                url = url.join(next).map_err(|_| "Некорректное перенаправление")?;
            }
            _ => return Err(format!("Сервис обновления ответил HTTP {}", r.status())),
        }
    }
    Err("Слишком много перенаправлений обновления".into())
}

pub fn check() -> Result<Option<Release>, String> {
    let channel = MANIFEST_URL.filter(|s| !s.trim().is_empty())
        .ok_or("Канал обновлений не настроен в этой сборке.")?;
    let resp = get_drive(channel)?;
    let mut raw = Vec::new();
    resp.into_reader()
        .take(64 * 1024 + 1)
        .read_to_end(&mut raw)
        .map_err(|_| "Манифест обновления не прочитался".to_string())?;
    if raw.len() > 64 * 1024 {
        return Err("Манифест обновления слишком большой".into());
    }
    let text = String::from_utf8_lossy(&raw);
    let release: Release = serde_json::from_str(&text)
        .map_err(|_| "Манифест обновления повреждён".to_string())?;
    if release.version_code > VERSION_CODE {
        if !drive_host_ok(&release.apk_url) {
            return Err("В манифесте ссылка не на Google Drive, обновление остановлено".into());
        }
        expected_digest(&release.sha256)?;
        Ok(Some(release))
    } else {
        Ok(None)
    }
}

pub fn download(release: &Release) -> Result<PathBuf, String> {
    let expected = expected_digest(&release.sha256)?;
    let resp = get_drive(&release.apk_url)?;
    let dir = crate::store::data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dst = dir.join("scroll-update.apk");
    // Unique private spool; on failure or cancellation Drop discards only this attempt.
    let mut file = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
    copy_verified(resp.into_reader(), &mut file, &expected, MIN_APK_BYTES, MAX_APK_BYTES)?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    file.persist(&dst).map_err(|e| e.to_string())?;
    Ok(dst)
}

fn copy_verified(mut src: impl Read, mut dst: impl Write, expected: &[u8; 32], min: u64, max: u64) -> Result<(), String> {
    let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
    let mut head = Vec::with_capacity(2);
    let mut total = 0u64;
    let mut buf = [0; 32768];
    loop {
        let n = match src.read(&mut buf) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            other => other.map_err(|_| "Сеть оборвалась при скачивании обновления")?,
        };
        if n == 0 { break; }
        total += n as u64;
        if total > max { return Err("Файл обновления слишком большой".into()); }
        head.extend_from_slice(&buf[..(2-head.len()).min(n)]);
        digest.update(&buf[..n]);
        dst.write_all(&buf[..n]).map_err(|e| e.to_string())?;
    }
    if total < min || head != b"PK" {
        return Err("Файл обновления не похож на APK".into());
    }
    if digest.finish().as_ref() != expected {
        return Err("Контрольная сумма обновления не совпала, установка остановлена".into());
    }
    Ok(())
}

/// Установка скачанного APK через PackageInstaller (Java Updater по JNI).
#[cfg(target_os = "android")]
pub fn install(app: &slint::android::AndroidApp, path: &std::path::Path) -> Result<(), String> {
    unsafe {
        crate::jni_bridge::install(
            app.vm_as_ptr().cast(),
            app.activity_as_ptr().cast(),
            &path.to_string_lossy(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_drive_https_hosts() {
        assert!(drive_host_ok(
            "https://drive.usercontent.google.com/download?id=x"
        ));
        assert!(!drive_host_ok("http://drive.google.com/x"));
        assert!(!drive_host_ok("https://evil.example/scroll.apk"));
        assert!(!drive_host_ok("https://drive.google.com.evil.example/x"));
    }

    #[test]
    fn missing_or_short_digest_is_rejected() {
        for s in ["", "ab", &"z".repeat(64)] { assert!(expected_digest(s).is_err()); }
    }

    #[test]
    fn exact_stream_survives_short_first_read_and_fails_closed() {
        let bytes = b"PKlocal-test-not-an-apk";
        let expected: [u8; 32] = ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().try_into().unwrap();
        let mut out = Vec::new();
        copy_verified((&bytes[..1]).chain(&bytes[1..]), &mut out, &expected, 2, 100).unwrap();
        assert_eq!(out, bytes);
        assert!(copy_verified(&bytes[..], std::io::sink(), &[0;32], 2, 100).is_err());
        assert!(copy_verified(&bytes[..], std::io::sink(), &expected, 2, 3).is_err());
        assert!(copy_verified(&b"not a zip"[..], std::io::sink(), &expected, 2, 100).is_err());
    }

    #[test]
    fn manifest_parses() {
        let r: Release = serde_json::from_str(
            r#"{"versionCode":6,"versionName":"0.6.0","apkUrl":"https://drive.usercontent.google.com/download?id=x","notes":"n","sha256":"ab"}"#,
        )
        .unwrap();
        assert_eq!(r.version_code, 6);
        assert_eq!(r.sha256, "ab");
    }
}

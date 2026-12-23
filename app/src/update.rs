//! Обновление через само приложение: манифест и APK в Google Drive Максима
//! (scroll-update.json и scroll.apk, доступ по ссылке anyone/reader).
//! Кнопка в «Ещё»: проверить -> скачать -> PackageInstaller (Java-мост).

use serde::Deserialize;
use std::io::{Read, Write};
use std::path::PathBuf;

pub const VERSION_CODE: i64 = 8;
pub const VERSION_NAME: &str = "0.7.1";
/// scroll-update.json в Drive, anyone/reader.
pub const MANIFEST_URL: &str = "https://drive.usercontent.google.com/download?id=1kShACmTnUXWsiBxVR5FLu0si_5Td1j_O&export=download&confirm=t";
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
    /// SHA-256 скачиваемого APK (hex). Если задан в манифесте, несовпадение
    /// останавливает установку до PackageInstaller.
    #[serde(default)]
    pub sha256: String,
}

/// Минимальный SHA-256 без внешних крейтов: нужен только для проверки APK.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
        0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
        0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
        0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
        0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
        0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
        0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
        0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i*4], chunk[i*4+1], chunk[i*4+2], chunk[i*4+3]]);
        }
        for i in 16..64 {
            let s0 = w[i-15].rotate_right(7) ^ w[i-15].rotate_right(18) ^ (w[i-15] >> 3);
            let s1 = w[i-2].rotate_right(17) ^ w[i-2].rotate_right(19) ^ (w[i-2] >> 10);
            w[i] = w[i-16].wrapping_add(s0).wrapping_add(w[i-7]).wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        for (slot, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(v);
        }
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(10))
        .timeout_read(std::time::Duration::from_secs(60))
        .redirects(5)
        .build()
}

fn drive_host_ok(url: &str) -> bool {
    // Только HTTPS и только хосты Drive: манифест не должен уводить
    // скачивание исполняемого файла на чужой сервер.
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    matches!(
        host,
        "drive.usercontent.google.com" | "drive.google.com" | "docs.google.com"
    ) || host.ends_with(".googleusercontent.com")
}

pub fn check() -> Result<Option<Release>, String> {
    let resp = agent()
        .get(MANIFEST_URL)
        .call()
        .map_err(|e| format!("Не удалось проверить обновление: {e}"))?;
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
        Ok(Some(release))
    } else {
        Ok(None)
    }
}

pub fn download(release: &Release) -> Result<PathBuf, String> {
    if !drive_host_ok(&release.apk_url) {
        return Err("Ссылка обновления не на Google Drive".into());
    }
    let resp = agent()
        .get(&release.apk_url)
        .call()
        .map_err(|e| format!("Не удалось скачать обновление: {e}"))?;
    let dir = crate::store::data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join("scroll-update.apk.part");
    let dst = dir.join("scroll-update.apk");
    let mut reader = resp.into_reader().take(MAX_APK_BYTES + 1);
    let mut file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let mut buf = [0u8; 65536];
    let mut total: u64 = 0;
    let mut head = [0u8; 2];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|_| "Сеть оборвалась при скачивании обновления".to_string())?;
        if n == 0 {
            break;
        }
        if total == 0 && n >= 2 {
            head = [buf[0], buf[1]];
        }
        total += n as u64;
        if total > MAX_APK_BYTES {
            let _ = std::fs::remove_file(&tmp);
            return Err("Файл обновления слишком большой".into());
        }
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
    }
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    if total < 1024 * 1024 || head != *b"PK" {
        let _ = std::fs::remove_file(&tmp);
        return Err("Скачался не APK (Drive мог отдать заглушку), повтори позже".into());
    }
    if !release.sha256.trim().is_empty() {
        let bytes = std::fs::read(&tmp).map_err(|e| e.to_string())?;
        if !sha256_hex(&bytes).eq_ignore_ascii_case(release.sha256.trim()) {
            let _ = std::fs::remove_file(&tmp);
            return Err(
                "Контрольная сумма обновления не совпала, установка остановлена".into(),
            );
        }
    }
    std::fs::rename(&tmp, &dst).map_err(|e| e.to_string())?;
    Ok(dst)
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
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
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

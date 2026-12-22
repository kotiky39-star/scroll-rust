//! Offline preparation of a same-account conditional update. Never authenticates,
//! opens a URL, or performs a write. Caller must pin the authenticated account and
//! row version for the whole preview/confirmation/CAS sequence.
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

type Obj = Map<String, Value>;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_ENTRIES: usize = 20_000;
const ROOT: &[&str] = &[
    "library",
    "progress",
    "read",
    "bookmarks",
    "notes",
    "updatedAt",
];
const BOOK: &[&str] = &[
    "id",
    "source",
    "slug",
    "title",
    "altTitle",
    "desc",
    "status",
    "year",
    "tags",
    "lastChapter",
    "shelf",
    "updatedAt",
];
const PROGRESS: &[&str] = &[
    "mangaId",
    "title",
    "chapterId",
    "chapter",
    "page",
    "pages",
    "updated",
    "updatedAt",
];
const MARK: &[&str] = &[
    "id",
    "mangaId",
    "title",
    "chapterId",
    "chapter",
    "page",
    "createdAt",
];
const NOTE: &[&str] = &["mangaId", "title", "chapter", "text", "updatedAt"];
const ERR_SENSITIVE:&str="В состоянии обнаружены поля учётной записи, доступа или локальных файлов. Отправка запрещена; исходное состояние не изменено.";
const ERR_SHAPE: &str = "Неизвестный или повреждённый формат состояния; отправка запрещена.";
fn canonical(k: &str) -> String {
    k.chars()
        .filter(char::is_ascii_alphanumeric)
        .flat_map(char::to_lowercase)
        .collect()
}
fn reject_key(k: &str) -> bool {
    let s = canonical(k);
    s.is_empty()
        || matches!(
            s.as_str(),
            "auth"
                | "authentication"
                | "authorization"
                | "session"
                | "sessions"
                | "account"
                | "credentials"
                | "credential"
                | "token"
                | "tokens"
                | "keyring"
                | "apikey"
                | "jwt"
                | "secret"
                | "secrets"
                | "password"
                | "passphrase"
                | "cookie"
                | "cookies"
                | "setcookie"
                | "email"
                | "phone"
                | "userid"
                | "useruuid"
                | "stateownerid"
                | "ownerid"
                | "deviceid"
                | "downloads"
                | "imports"
                | "localfiles"
                | "filepath"
                | "localpath"
                | "filesystempath"
                | "storagepath"
                | "contenturi"
                | "fileuri"
                | "keystore"
                | "incognito"
                | "proto"
                | "prototype"
                | "constructor"
        )
        || [
            "privatekey",
            "signingkey",
            "accesskey",
            "apikey",
            "secret",
            "bearerauth",
            "authorizationheader",
            "password",
            "refreshcredential",
        ]
        .iter()
        .any(|needle| s.contains(needle))
        || s.ends_with("token")
        || s.ends_with("password")
        || s.ends_with("secret")
        || s.ends_with("privatekey")
        || s.ends_with("authorization")
        || s.ends_with("credentials")
}
fn reject_text(s: &str) -> bool {
    let t = s.trim_start();
    let low = t.to_ascii_lowercase();
    if low.starts_with("bearer ")
        || low.starts_with("basic ")
        || low.starts_with("file://")
        || low.starts_with("content://")
        || [
            "/data/user/",
            "/data/data/",
            "/storage/emulated/",
            "/sdcard/",
            "/home/",
            "/users/",
        ]
        .iter()
        .any(|p| low.starts_with(p))
        || low.contains("-----begin private key-----")
    {
        return true;
    }
    if low.starts_with("http://") || low.starts_with("https://") {
        let rest = low.split_once("://").map_or("", |(_, r)| r);
        let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
        if auth.contains('@') {
            return true;
        }
        if let Some((_, query)) = rest.split_once('?') {
            for kv in query.split(['&', '#']) {
                let k = kv.split('=').next().unwrap_or("");
                if reject_key(k)
                    || matches!(
                        canonical(k).as_str(),
                        "sig" | "signature" | "xamzsignature" | "key"
                    )
                {
                    return true;
                }
            }
        }
    }
    false
}
fn validate_tree(value: &Value) -> Result<(), String> {
    // Unknown server fields are preserved, not reinterpreted. Refuse structures whose
    // safe handling we cannot establish; never sanitize a server record destructively.
    // Only keys of the known id-indexed top-level tables are data rather than
    // field names. Example: the book slug "senkuro:secret-garden".
    fn id_table(k: &str) -> bool {
        matches!(
            k,
            "library"
                | "progress"
                | "notes"
                | "read"
                | "libraryDeleted"
                | "notesDeleted"
                | "progressDeleted"
                | "bookmarksDeleted"
                | "mangaPrefs"
                | "knownLatest"
                | "newChapters"
        )
    }
    fn provider_key(k: &str) -> bool {
        let Some((provider, slug)) = k.split_once(':') else {
            return false;
        };
        matches!(
            provider,
            "senkuro" | "lib" | "remanga" | "comick" | "madara"
        ) && !slug.is_empty()
            && slug
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ':' | '-' | '_' | '.' | '~'))
            && safe_id(k)
    }
    let mut stack = vec![(value, 0u8, false)];
    let (mut n, mut bytes) = (0usize, 0usize);
    while let Some((v, d, indexing_ids)) = stack.pop() {
        n += 1;
        if n > 320_000 || d > 32 || bytes > MAX_BYTES {
            return Err(ERR_SHAPE.into());
        }
        match v {
            Value::Object(o) => {
                if o.len() > MAX_ENTRIES {
                    return Err(ERR_SHAPE.into());
                }
                for (k, x) in o {
                    if k.len() > 1100
                        || (reject_key(k) && !(indexing_ids && provider_key(k)))
                        || reject_text(k)
                    {
                        return Err(ERR_SENSITIVE.into());
                    }
                    bytes = bytes.saturating_add(k.len() + 3);
                    stack.push((x, d + 1, d == 0 && id_table(k)));
                }
            }
            Value::Array(a) => {
                if a.len() > MAX_ENTRIES {
                    return Err(ERR_SHAPE.into());
                }
                stack.extend(a.iter().map(|x| (x, d + 1, false)));
            }
            Value::String(s) => {
                if reject_text(s) {
                    return Err(ERR_SENSITIVE.into());
                }
                bytes = bytes.saturating_add(s.len() + 2);
            }
            _ => bytes = bytes.saturating_add(5),
        }
    }
    if bytes > MAX_BYTES {
        return Err(ERR_SHAPE.into());
    }
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            if self.0 > MAX_BYTES {
                return Err(std::io::Error::other("budget"));
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    // Escaping can make a JSON value much larger than its UTF-8 string content.
    serde_json::to_writer(Counter(0), value).map_err(|_| ERR_SHAPE.to_string())?;
    Ok(())
}
fn object(v: &Value) -> Result<&Obj, String> {
    v.as_object().ok_or_else(|| ERR_SHAPE.into())
}
fn allow(o: &Obj, keys: &[&str]) -> Result<(), String> {
    if o.keys().all(|k| keys.contains(&k.as_str())) {
        Ok(())
    } else {
        Err("Локальная копия содержит непереносимые поля; отправка запрещена.".into())
    }
}
fn tick(o: &Obj, key: &str) -> Result<i64, String> {
    if let Some(v) = o.get(key) {
        let t = v.as_i64().ok_or(ERR_SHAPE)?;
        if t < 0 {
            return Err(ERR_SHAPE.into());
        }
        Ok(t)
    } else {
        Ok(0)
    }
}
fn stamp(o: &Obj, kind: &str) -> Result<i64, String> {
    if kind == "bookmarks" {
        tick(o, "createdAt")
    } else {
        let t = tick(o, "updatedAt")?;
        if t == 0 {
            tick(o, "updated")
        } else {
            Ok(t)
        }
    }
}
fn remove_at(root: &Obj, table: &str, id: &str) -> Result<i64, String> {
    match root.get(table) {
        None => Ok(0),
        Some(v) => {
            let o = object(v)?;
            tick(o, id)
        }
    }
}
fn mut_table<'a>(root: &'a mut Obj, k: &str) -> Result<&'a mut Obj, String> {
    root.entry(k.to_owned())
        .or_insert_with(|| Value::Object(Obj::new()))
        .as_object_mut()
        .ok_or_else(|| ERR_SHAPE.into())
}
fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 1024
        && !id.chars().any(|c| {
            c.is_control() || c.is_whitespace() || matches!(c, '/' | '\\' | '?' | '#' | '@')
        })
        && !id.starts_with("local:")
        && !id.starts_with("imp-")
}
fn field_id<'a>(o: &'a Obj, k: &str) -> Result<&'a str, String> {
    o.get(k)
        .and_then(Value::as_str)
        .filter(|s| safe_id(s))
        .ok_or_else(|| ERR_SHAPE.into())
}
fn validate_local_row(k: &str, id: &str, o: &Obj) -> Result<(), String> {
    let allowed = match k {
        "library" => BOOK,
        "progress" => PROGRESS,
        "bookmarks" => MARK,
        "notes" => NOTE,
        _ => return Err(ERR_SHAPE.into()),
    };
    allow(o, allowed)?;
    if !safe_id(id) {
        return Err(ERR_SHAPE.into());
    }
    for (key, v) in o {
        let valid = match key.as_str() {
            "year" => v.is_null() || v.as_i64().is_some(),
            "updatedAt" | "updated" | "createdAt" | "page" | "pages" => v.as_u64().is_some(),
            "tags" => v
                .as_array()
                .is_some_and(|a| a.len() <= 2048 && a.iter().all(Value::is_string)),
            _ => v.is_string(),
        };
        if !valid {
            return Err(ERR_SHAPE.into());
        }
    }
    if k == "library" {
        if field_id(o, "id")? != id
            || !matches!(
                o.get("source").and_then(Value::as_str),
                Some("mangadex" | "mangalib" | "senkuro")
            )
        {
            return Err(ERR_SHAPE.into());
        }
    } else {
        let manga = field_id(o, "mangaId")?;
        if k == "progress" && manga != id {
            return Err(ERR_SHAPE.into());
        }
        if k != "notes" {
            field_id(o, "chapterId")?;
            let p = o
                .get("page")
                .and_then(Value::as_u64)
                .filter(|p| *p < 10000)
                .ok_or(ERR_SHAPE)?;
            if k == "progress"
                && o.get("pages")
                    .and_then(Value::as_u64)
                    .is_none_or(|n| n <= p || n > 10000)
            {
                return Err(ERR_SHAPE.into());
            }
        }
    }
    Ok(())
}
#[derive(Default)]
struct Counts {
    added: usize,
    changed: usize,
    ties: usize,
    deleted: usize,
    older: usize,
    uncertain: usize,
}
/// Update only fields the local exporter actually supports; never replace the
/// whole remote row. At equal timestamps an actual difference is a preview
/// conflict, not a license to pick a lexical winner.
fn overlay_row(
    existing: &mut Value,
    local: &Obj,
    kind: &str,
    keep_id: bool,
    c: &mut Counts,
) -> Result<(), String> {
    let saved = existing.as_object_mut().ok_or(ERR_SHAPE)?;
    let local_time = stamp(local, kind)?;
    let remote_time = stamp(saved, kind)?;
    let changed = local
        .iter()
        .any(|(k, v)| !(keep_id && k == "id") && saved.get(k) != Some(v));
    if !changed {
        return Ok(());
    }
    if local_time <= remote_time {
        if local_time == remote_time {
            c.ties += 1
        } else {
            c.older += 1
        }
        return Ok(());
    }
    for (k, v) in local {
        if !(keep_id && k == "id") {
            saved.insert(k.clone(), v.clone());
        }
    }
    c.changed += 1;
    Ok(())
}
fn maps(
    remote: &Obj,
    out: &mut Obj,
    portable: &Obj,
    kind: &str,
    tomb: &str,
    c: &mut Counts,
) -> Result<(), String> {
    let Some(v) = portable.get(kind) else {
        return Ok(());
    };
    let rows = object(v)?;
    if rows.is_empty() {
        return Ok(());
    }
    let dest = mut_table(out, kind)?;
    for (id, v) in rows {
        let o = object(v)?;
        validate_local_row(kind, id, o)?;
        let at = stamp(o, kind)?;
        let deleted = remove_at(remote, tomb, id)?;
        if deleted != 0 && deleted >= at {
            c.deleted += 1;
            continue;
        }
        match dest.get_mut(id) {
            Some(prev) => overlay_row(prev, o, kind, false, c)?,
            None => {
                dest.insert(id.clone(), v.clone());
                c.added += 1;
            }
        }
    }
    Ok(())
}
fn mark_key(o: &Obj) -> Option<(String, String, u64)> {
    Some((
        o.get("mangaId")?.as_str()?.into(),
        o.get("chapterId")?.as_str()?.into(),
        o.get("page")?.as_u64()?,
    ))
}
fn bookmarks(remote: &Obj, out: &mut Obj, portable: &Obj, c: &mut Counts) -> Result<(), String> {
    let Some(v) = portable.get("bookmarks") else {
        return Ok(());
    };
    let local = v.as_array().ok_or(ERR_SHAPE)?;
    if local.is_empty() {
        return Ok(());
    }
    let dst = out
        .entry("bookmarks")
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or(ERR_SHAPE)?;
    let mut by_id = BTreeMap::new();
    let mut by_key = BTreeMap::new();
    for (i, v) in dst.iter().enumerate() {
        let o = object(v)?;
        if let Some(id) = o.get("id").and_then(Value::as_str) {
            if by_id.insert(id.to_owned(), i).is_some() {
                return Err("На сервере обнаружены неоднозначные идентификаторы закладок; запрос не подготовлен.".into());
            }
        }
        if let Some(k) = mark_key(o) {
            if by_key.insert(k, i).is_some() {
                return Err(
                    "На сервере несколько закладок одной страницы; требуется ручная сверка.".into(),
                );
            }
        }
    }
    let empty = Obj::new();
    let tombs = match remote.get("bookmarksDeleted") {
        Some(v) => object(v)?,
        None => &empty,
    };
    let mut newest_unknown = 0;
    for id in tombs.keys() {
        let at = tick(tombs, id)?;
        if !by_id.contains_key(id) && !id.starts_with("bm-rust-") {
            newest_unknown = newest_unknown.max(at)
        }
    }
    for v in local {
        let o = object(v)?;
        let id = field_id(o, "id")?;
        validate_local_row("bookmarks", id, o)?;
        let k = mark_key(o).ok_or(ERR_SHAPE)?;
        let stamp = stamp(o, "bookmarks")?;
        let del = tick(tombs, id)?;
        if del > 0 && del >= stamp {
            c.deleted += 1;
            continue;
        }
        let i_id = by_id.get(id).copied();
        let i_key = by_key.get(&k).copied();
        if i_id.is_some() && i_id != i_key {
            c.ties += 1;
            continue;
        }
        if let Some(i) = i_key {
            let old_id = dst[i].get("id").and_then(Value::as_str).ok_or(ERR_SHAPE)?;
            let del = tick(tombs, old_id)?;
            if del > 0 && del >= stamp {
                c.deleted += 1;
                continue;
            }
            overlay_row(&mut dst[i], o, "bookmarks", true, c)?;
        } else if newest_unknown > 0 && stamp <= newest_unknown {
            c.uncertain += 1;
        } else {
            let i = dst.len();
            dst.push(v.clone());
            by_key.insert(k, i);
            by_id.insert(id.to_owned(), i);
            c.added += 1;
        }
    }
    Ok(())
}
/// `remote` is a validated same-user cloud state (not credentials, not an API
/// response envelope); `{}` is allowed only after the caller confirmed no row.
/// `portable` is the exported v2 `state`, not the complete backup envelope.
pub fn overlay_remote(remote: &Value, portable: &Value) -> Result<(Value, String), String> {
    validate_tree(remote)?;
    validate_tree(portable)?;
    let existing = object(remote)?;
    let local = object(portable)?;
    allow(local, ROOT)?;
    // A response envelope or error object must never be treated as an empty state.
    if !existing.is_empty()
        && ![
            "library",
            "progress",
            "read",
            "bookmarks",
            "notes",
            "history",
            "settings",
            "updatedAt",
            "stats",
            "libraryDeleted",
            "notesDeleted",
            "progressDeleted",
            "bookmarksDeleted",
        ]
        .iter()
        .any(|k| existing.contains_key(*k))
    {
        return Err(ERR_SHAPE.into());
    }
    for f in ROOT {
        if !local.contains_key(*f) {
            return Err(ERR_SHAPE.into());
        }
    }
    for k in [
        "libraryDeleted",
        "progressDeleted",
        "notesDeleted",
        "bookmarksDeleted",
    ] {
        if let Some(v) = existing.get(k) {
            let tomb = object(v)?;
            for key in tomb.keys() {
                tick(tomb, key)?;
            }
        }
    }
    let mut merged = existing.clone();
    let mut c = Counts::default();
    for (kind, tomb) in [
        ("library", "libraryDeleted"),
        ("progress", "progressDeleted"),
        ("notes", "notesDeleted"),
    ] {
        maps(existing, &mut merged, local, kind, tomb, &mut c)?;
    }
    let reads = object(&local["read"])?;
    if !reads.is_empty() {
        let dst = mut_table(&mut merged, "read")?;
        for (id, v) in reads {
            if !safe_id(id) || v != &Value::Bool(true) {
                return Err(ERR_SHAPE.into());
            }
            if dst.get(id) != Some(v) {
                dst.insert(id.clone(), Value::Bool(true));
                c.added += 1;
            }
        }
    }
    bookmarks(existing, &mut merged, local, &mut c)?;
    let local_stamp = tick(local, "updatedAt")?;
    let server_stamp = tick(existing, "updatedAt")?;
    // A table allocated while checking stale entries must not create data or
    // advance the remote version if every entry was rejected.
    for k in ["library", "progress", "read", "notes", "bookmarks"] {
        if !existing.contains_key(k)
            && merged.get(k).is_some_and(|v| {
                v.as_object().is_some_and(Obj::is_empty) || v.as_array().is_some_and(Vec::is_empty)
            })
        {
            merged.remove(k);
        }
    }
    if merged != *existing {
        merged.insert(
            "updatedAt".into(),
            Value::from(local_stamp.max(server_stamp)),
        );
    }
    let result = Value::Object(merged);
    validate_tree(&result)?;
    let known: BTreeSet<_> = [
        "library",
        "progress",
        "read",
        "bookmarks",
        "notes",
        "updatedAt",
    ]
    .into_iter()
    .collect();
    let retained = existing
        .keys()
        .filter(|k| !known.contains(k.as_str()))
        .count();
    Ok((result,format!("Добавлено: {}; обновлено: {}. Более свежие данные сервера сохранены: {}; при равном времени оставлены серверные: {}. Восстановление удалённых записей заблокировано: {}; неоднозначных закладок пропущено: {}. Разделов вне локальной схемы сохранено: {}. Пока это только предпросмотр.",c.added,c.changed,c.older,c.ties,c.deleted,c.uncertain,retained)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn portable() -> Value {
        json!({"library":{"senkuro:forest":{"id":"senkuro:forest","source":"senkuro","slug":"forest","title":"Changed","shelf":"planned","updatedAt":70}},"progress":{"senkuro:forest":{"mangaId":"senkuro:forest","title":"Changed","chapterId":"senkuro:1","chapter":"1","page":3,"pages":8,"updatedAt":70}},"read":{"senkuro:1":true},"notes":{"senkuro:1":{"mangaId":"senkuro:forest","title":"Changed","chapter":"1","text":"new note","updatedAt":70}},"bookmarks":[{"id":"bm-rust-senkuro:forest|senkuro:1|3","mangaId":"senkuro:forest","title":"Changed","chapterId":"senkuro:1","chapter":"1","page":3,"createdAt":70}],"updatedAt":99})
    }
    #[test]
    fn merger_preserves_remote_unknown_fields_and_categories_and_never_mutates_arguments() {
        let remote = json!({"library":{"senkuro:forest":{"id":"senkuro:forest","title":"Old","source":"senkuro","shelf":"reading","updatedAt":10,"annotations":{"kind":"paper","nested":[3,4]}}},"futureLayout":{"v":3,"arr":["new",7]},"stats":{"pages":43},"updatedAt":55});
        let before = remote.clone();
        let p = portable();
        let (m, s) = overlay_remote(&remote, &p).unwrap();
        assert_eq!(m["library"]["senkuro:forest"]["title"], "Changed");
        assert_eq!(
            m["library"]["senkuro:forest"]["annotations"],
            before["library"]["senkuro:forest"]["annotations"]
        );
        assert_eq!(m["futureLayout"], before["futureLayout"]);
        assert_eq!(m["stats"], before["stats"]);
        assert!(s.contains("предпросмотр"));
        assert_eq!(remote, before);
        let (again, _) = overlay_remote(&m, &p).unwrap();
        assert_eq!(m, again);
    }
    #[test]
    fn ticks_and_tombstones_protect_latest_data() {
        let remote = json!({"library":{"senkuro:forest":{"id":"senkuro:forest","title":"Keep","updatedAt":75}},"progressDeleted":{"senkuro:forest":70},"notes":{"senkuro:1":{"mangaId":"senkuro:forest","title":"Server","chapter":"1","text":"keep note","updatedAt":70}},"notesDeleted":{"other":100},"read":{"server-chapter":true}});
        let (m, s) = overlay_remote(&remote, &portable()).unwrap();
        assert_eq!(m["library"]["senkuro:forest"]["title"], "Keep");
        assert!(m["progress"].get("senkuro:forest").is_none());
        assert_eq!(m["notes"]["senkuro:1"]["text"], "keep note");
        assert_eq!(m["read"]["server-chapter"], true);
        assert_eq!(m["read"]["senkuro:1"], true);
        assert!(s.contains("равном времени оставлены серверные: 1"));
        assert!(s.contains("удалённых записей заблокировано: 1"));
    }
    #[test]
    fn same_page_uses_original_bookmark_id_and_unknown_fields() {
        let r = json!({"bookmarks":[{"id":"bm-original","mangaId":"senkuro:forest","chapterId":"senkuro:1","page":3,"createdAt":40,"legacyMarker":42}]});
        let (m, _) = overlay_remote(&r, &portable()).unwrap();
        let a = m["bookmarks"].as_array().unwrap();
        assert_eq!(a.len(), 1);
        assert_eq!(a[0]["id"], "bm-original");
        assert_eq!(a[0]["createdAt"], 70);
        assert_eq!(a[0]["legacyMarker"], 42);
    }
    #[test]
    fn ambiguous_old_bookmark_tombstone_does_not_revive_a_deleted_page() {
        let r = json!({"bookmarks":[],"bookmarksDeleted":{"bm-unrecoverable":80}});
        let (m, s) = overlay_remote(&r, &portable()).unwrap();
        assert_eq!(m["bookmarks"], json!([]));
        assert_eq!(m["bookmarksDeleted"], r["bookmarksDeleted"]);
        assert!(s.contains("неоднозначных закладок пропущено: 1"));
    }
    #[test]
    fn equal_timestamp_never_overwrites_or_leaks_conflicting_text() {
        let r = json!({"notes":{"senkuro:1":{"text":"sensitive reader notes not in summary","updatedAt":70}}});
        let (m, s) = overlay_remote(&r, &portable()).unwrap();
        assert_eq!(m["notes"], r["notes"]);
        assert!(!s.contains("sensitive reader notes"));
        assert!(!s.contains("new note"));
    }
    #[test]
    fn sensitive_unknown_remote_local_paths_or_unspecified_portable_categories_abort() {
        let p = portable();
        for bad in [
            json!({"settings":{},"future":{"session":{"refresh_token":"synthetic-only"}}}),
            json!({"history":[],"future":{"profile":{"accessKeyId":"synthetic-only"}}}),
            json!({"notes":{},"future":{"x":"content://example/shared"}}),
            json!({"library":{},"future":{"image":"https://example.invalid/a?signature=synthetic"}}),
            json!({"library":{},"future":{"sample":"Bearer synthetic"}}),
        ] {
            let before = bad.clone();
            assert!(overlay_remote(&bad, &p).is_err());
            assert_eq!(before, bad)
        }
        let mut p = p;
        p["futureLocalField"] = json!(true);
        assert!(overlay_remote(&json!({}), &p).is_err());
        p.as_object_mut().unwrap().remove("futureLocalField");
        p["notes"]["senkuro:1"]["personal_extra"] = json!("not portable");
        assert!(overlay_remote(&json!({}), &p).is_err());
    }
    #[test]
    fn deleted_only_overlay_does_not_create_empty_tables_or_advance_version() {
        let r = json!({"libraryDeleted":{"senkuro:forest":80},"bookmarksDeleted":{"bm-unknown":80},"updatedAt":50});
        let mut p = portable();
        for key in ["progress", "read", "notes"] {
            p[key] = json!({});
        }
        let (actual, summary) = overlay_remote(&r, &p).unwrap();
        assert_eq!(actual, r);
        assert!(summary.contains("неоднозначных закладок пропущено: 1"));
    }
    #[test]
    fn sensitive_words_in_valid_catalog_ids_are_not_credential_field_names() {
        let mut p = portable();
        let mut b = p["library"]
            .as_object_mut()
            .unwrap()
            .remove("senkuro:forest")
            .unwrap();
        b["id"] = json!("senkuro:secret-garden");
        b["slug"] = json!("secret-garden");
        p["library"]["senkuro:secret-garden"] = b;
        let r = json!({"library":{"senkuro:secret-garden":{"id":"senkuro:secret-garden","updatedAt":10}}});
        assert_eq!(
            overlay_remote(&r, &p).unwrap().0["library"]["senkuro:secret-garden"]["title"],
            "Changed"
        );
        assert!(overlay_remote(
            &json!({"library":{},"unknown":{"senkuro:secret-garden":42}}),
            &p
        )
        .is_err());
    }
    #[test]
    #[ignore = "provide pinned SCROLL_REFERENCE_JS and Node.js; offline only"]
    fn original_cloud_payload_roundtrip() {
        use std::{
            io::Write,
            process::{Command, Stdio},
        };
        fn original(input: &Value) -> Value {
            let mut proc = Command::new("node")
                .args(["-e", include_str!("../../tests/cloud-merge-reference.cjs")])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            proc.stdin
                .take()
                .unwrap()
                .write_all(&serde_json::to_vec(input).unwrap())
                .unwrap();
            let out = proc.wait_with_output().unwrap();
            assert!(out.status.success());
            serde_json::from_slice(&out.stdout).unwrap()
        }
        let source = original(
            &json!({"library":{"senkuro:forest":{"title":"Before","updatedAt":10,"extraField":3}},
          "progressDeleted":{"senkuro:forest":88},"stats":{"pages":9,"days":{"2026-01-03":{"seconds":41}}},
          "settings":{"theme":"gray","incognito":true},"mangaPrefs":{"senkuro:forest":{"lang":"en","updatedAt":50}}}),
        );
        assert!(source["settings"].get("incognito").is_none());
        let (m, _) = overlay_remote(&source, &portable()).unwrap();
        let reread = original(&m);
        assert_eq!(reread["library"]["senkuro:forest"]["title"], "Changed");
        assert_eq!(reread["library"]["senkuro:forest"]["extraField"], 3);
        assert_eq!(reread["stats"], source["stats"]);
        assert_eq!(reread["mangaPrefs"], source["mangaPrefs"]);
        assert_eq!(reread["settings"], source["settings"]);
        assert_eq!(reread["progressDeleted"], source["progressDeleted"]);
        assert_eq!(reread["progress"], json!({}));
        assert_eq!(reread["bookmarks"].as_array().unwrap().len(), 1);
    }
    #[test]
    fn malformed_envelopes_capacity_and_explicit_empty_row() {
        let p = portable();
        assert!(overlay_remote(&Value::Null, &p).is_err());
        assert!(overlay_remote(&json!({"status":"not found"}), &p).is_err());
        assert!(overlay_remote(&json!({"libraryDeleted":{"id":"yesterday"}}), &p).is_err());
        let mut many = p.clone();
        many["notes"]["senkuro:1"]["text"] = json!("\u{1}".repeat(1_500_000));
        assert!(overlay_remote(&json!({}), &many).is_err());
        let (m, _) = overlay_remote(&json!({}), &p).unwrap();
        assert_eq!(m["library"]["senkuro:forest"]["title"], "Changed");
    }
}

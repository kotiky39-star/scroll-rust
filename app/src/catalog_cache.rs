//! Optional, bounded metadata cache. Does not contain account data or page images.
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::Path;
const MAX_FILE: u64 = 512 * 1024;
const MAX_ENTRIES: usize = 40;

#[derive(Serialize, Deserialize)]
struct Entry<V> {
    key: String,
    data: V,
}
fn file(root: &Path, key: &str) -> std::path::PathBuf {
    let name = crate::store::chapter_dir_name(key);
    root.join(format!("{name}.json"))
}
pub(crate) fn get<T: DeserializeOwned>(root: &Path, key: &str) -> Option<T> {
    let f = std::fs::File::open(file(root, key)).ok()?;
    let mut raw = Vec::new();
    f.take(MAX_FILE + 1).read_to_end(&mut raw).ok()?;
    if raw.len() as u64 > MAX_FILE {
        return None;
    }
    let entry: Entry<T> = serde_json::from_slice(&raw).ok()?;
    (entry.key == key).then_some(entry.data)
}
pub(crate) fn put<T: Serialize>(root: &Path, key: &str, data: &T) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    let raw = serde_json::to_vec(&Entry {
        key: key.to_owned(),
        data,
    })?;
    if raw.len() as u64 > MAX_FILE {
        return Ok(());
    }
    let mut f = tempfile::NamedTempFile::new_in(root)?;
    f.write_all(&raw)?;
    f.persist(file(root, key)).map_err(|e| e.error)?;
    let mut entries: Vec<_> = std::fs::read_dir(root)?
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_type().is_ok_and(|t| t.is_file())
                && e.path().extension().is_some_and(|x| x == "json")
        })
        .collect();
    if entries.len() > MAX_ENTRIES {
        entries.sort_by_cached_key(|e| e.metadata().ok().and_then(|m| m.modified().ok()));
        for e in entries.iter().take(entries.len() - MAX_ENTRIES) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_is_bounded_and_only_serves_the_exact_selection() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..45 {
            put(dir.path(), &format!("title-{i}"), &i).unwrap();
        }
        assert!(std::fs::read_dir(dir.path()).unwrap().count() <= 40);
        put(dir.path(), "query-1", &vec!["one"]).unwrap();
        assert_eq!(get::<Vec<String>>(dir.path(), "query-1").unwrap(), ["one"]);
        assert!(get::<Vec<String>>(dir.path(), "different").is_none());
        std::fs::write(
            file(dir.path(), "query-1"),
            br#"{"key":"wrong-query","data":["wrong"]}"#,
        )
        .unwrap();
        assert!(get::<Vec<String>>(dir.path(), "query-1").is_none());
    }
}

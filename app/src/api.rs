//! Источники манги: Senkuro, MangaDex, MangaLib.
//! Форматы ответов — как в рабочей «Туши» (tush-reader/assets/www/app.js),
//! там они проверены вживую.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

pub const UA: &str = "TushRust/0.1 (Android; manga reader)";
const BROWSER_UA: &str = "Mozilla/5.0 (Linux; Android 13; Redmi Note 10S) \
    AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Mobile Safari/537.36";

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Manga {
    pub id: String,       // senkuro:{slug} | {mangadex uuid} | lib:{slug_url}
    pub source: String,   // senkuro | mangadex | mangalib
    pub slug: String,
    pub title: String,
    pub alt_title: String,
    pub cover: String,
    pub desc: String,
    pub status: String, // ongoing | completed | hiatus | cancelled | ""
    pub year: Option<i64>,
    pub tags: Vec<String>,
    pub authors: Vec<String>,
    pub last_chapter: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Chapter {
    pub id: String,
    pub source: String,
    pub number: String,
    pub volume: String,
    pub title: String,
    pub lang: String,
    pub pages: i64,
    pub group: String,
    pub branch_id: Option<i64>,
    pub locked: bool,
}

pub fn source_label(source: &str) -> &'static str {
    match source {
        "local" => "С устройства",
        "senkuro" => "Senkuro",
        "mangalib" => "MangaLib",
        _ => "MangaDex",
    }
}

pub fn status_ru(status: &str) -> &'static str {
    match status {
        "ongoing" => "выходит",
        "completed" => "завершена",
        "hiatus" => "на паузе",
        "cancelled" => "закрыта",
        _ => "",
    }
}

/// Алиасы поиска под источник, как в рабочей «Туши».
pub fn alias_query(source: &str, q: &str) -> String {
    let key = q.trim().to_lowercase();
    let key = key.split_whitespace().collect::<Vec<_>>().join(" ");
    if ["свинарник", "dwaeji uri", "dwaeji", "dwaejiuri", "pigpen", "pig pen"]
        .contains(&key.as_str())
    {
        return match source {
            "mangalib" => "Свинарник".into(),
            "senkuro" => "dwaeji".into(),
            _ => "Pigpen".into(),
        };
    }
    q.trim().to_string()
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(25))
        .timeout_write(Duration::from_secs(10))
        .redirects(5)
        .build()
}

fn human(err: &ureq::Error, label: &str) -> String {
    match err {
        ureq::Error::Status(code, _) => match code {
            403 => format!(
                "{label} закрыл доступ (403) — возможен геоблок или антибот, проверь VPN"
            ),
            404 => format!("{label}: не найдено (404)"),
            429 => format!("{label}: слишком много запросов (429), подожди минуту"),
            500..=599 => format!("{label}: ошибка на стороне источника, попробуй позже"),
            _ => format!("{label} недоступен (HTTP {code})"),
        },
        ureq::Error::Transport(t) => {
            let msg = t.to_string().to_lowercase();
            if msg.contains("timed out") || msg.contains("timeout") {
                format!("{label} не ответил вовремя — сеть медленная или сайт завис")
            } else if msg.contains("dns") || msg.contains("resolve") {
                "Нет сети или DNS не отвечает".into()
            } else if msg.contains("certificate") || msg.contains("tls") {
                format!(
                    "{label}: сайт отдаёт сертификат, который телефон не принимает \
                     (часто виноваты VPN или фильтрация сети)"
                )
            } else {
                format!("{label} недоступен: сеть или источник не отвечают")
            }
        }
    }
}

fn headers_for(url: &str) -> Vec<(&'static str, &'static str)> {
    if url.contains("api.cdnlibs.org") || url.contains("api2.mangalib.me")
        || url.contains("cdnlibs.org") || url.contains("cdnrulib")
    {
        vec![
            ("User-Agent", BROWSER_UA),
            ("Referer", "https://mangalib.me/"),
            ("Origin", "https://mangalib.me"),
            ("Site-Id", "1"),
            ("Accept", "application/json"),
        ]
    } else if url.contains("uploads.mangadex.org") {
        vec![("User-Agent", BROWSER_UA), ("Referer", "https://mangadex.org/")]
    } else if url.contains("mangadex") {
        vec![("User-Agent", UA), ("Referer", "https://mangadex.org/")]
    } else {
        vec![("User-Agent", BROWSER_UA)]
    }
}

pub fn get_bytes(url: &str) -> Result<Vec<u8>, String> {
    let mut req = agent().get(url);
    for (k, v) in headers_for(url) {
        req = req.set(k, v);
    }
    let resp = req.call().map_err(|e| human(&e, "Источник"))?;
    let mut buf = Vec::new();
    use std::io::Read;
    resp.into_reader()
        .take(40 * 1024 * 1024 + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "Сеть оборвалась при загрузке".to_string())?;
    if buf.len() > 40 * 1024 * 1024 { return Err("Изображение больше 40 МБ.".into()); }
    Ok(buf)
}

fn get_json(url: &str, label: &str) -> Result<Value, String> {
    let mut req = agent().get(url);
    for (k, v) in headers_for(url) {
        req = req.set(k, v);
    }
    let resp = req.call().map_err(|e| human(&e, label))?;
    let text = resp
        .into_string()
        .map_err(|_| format!("{label} вернул не данные, а заглушку"))?;
    serde_json::from_str(&text)
        .map_err(|_| format!("{label} вернул не данные, а заглушку (антибот или сбой)"))
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn s(v: &Value) -> String {
    match v {
        Value::String(x) => x.clone(),
        Value::Number(x) => x.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn chapter_sort(a: &Chapter, b: &Chapter) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let an = a.number.parse::<f64>().ok();
    let bn = b.number.parse::<f64>().ok();
    match (an, bn) {
        (Some(_), None) => return Ordering::Less,
        (None, Some(_)) => return Ordering::Greater,
        _ => {}
    }
    let av = a.volume.parse::<f64>().unwrap_or(0.0);
    let bv = b.volume.parse::<f64>().unwrap_or(0.0);
    av.partial_cmp(&bv)
        .unwrap_or(Ordering::Equal)
        .then_with(|| {
            an.unwrap_or(0.0)
                .partial_cmp(&bn.unwrap_or(0.0))
                .unwrap_or(Ordering::Equal)
        })
        .then_with(|| a.id.cmp(&b.id))
}

pub struct CatalogPage {
    pub items: Vec<Manga>,
    pub has_next: bool,
    pub cursor: Option<String>,
}

/// page: 1-based для MangaLib, offset/24+1 для MangaDex; cursor — Senkuro.
pub fn catalog(
    source: &str,
    query: &str,
    page: u32,
    cursor: Option<&str>,
) -> Result<CatalogPage, String> {
    let q = alias_query(source, query);
    match source {
        "senkuro" => senkuro_catalog(&q, cursor),
        "mangalib" => lib_catalog(&q, page),
        _ => mangadex_catalog(&q, page),
    }
}

pub fn chapters(manga: &Manga) -> Result<Vec<Chapter>, String> {
    match manga.source.as_str() {
        "senkuro" => senkuro_chapters(manga),
        "mangalib" => lib_chapters(manga),
        _ => mangadex_chapters(manga),
    }
}

/// Обогащение карточки (описание/жанры/авторы), где источник отдаёт.
pub fn title_detail(manga: &Manga) -> Option<Manga> {
    match manga.source.as_str() {
        "senkuro" => senkuro_title(manga).ok(),
        "mangalib" => lib_title(manga).ok(),
        _ => None,
    }
}

pub fn page_urls(manga: &Manga, chapter: &Chapter) -> Result<Vec<String>, String> {
    match chapter.source.as_str() {
        "senkuro" => senkuro_pages(chapter),
        "mangalib" => lib_pages(manga, chapter),
        _ => mangadex_pages(chapter),
    }
}

/* ---------------- Senkuro (GraphQL) ---------------- */

const SENKURO_API: &str = "https://api.senkuro.com/graphql";
const SENKURO_FIELDS: &str = "slug titles { lang content } status type rating score \
    chapters cover { original { url } }";

fn senkuro_gql(query: &str, variables: Value) -> Result<Value, String> {
    let body = json!({ "query": query, "variables": variables }).to_string();
    let resp = agent()
        .post(SENKURO_API)
        .set("User-Agent", BROWSER_UA)
        .set("Content-Type", "application/json")
        .send_string(&body)
        .map_err(|e| human(&e, "Senkuro"))?;
    let text = resp
        .into_string()
        .map_err(|_| "Senkuro вернул не данные, а заглушку".to_string())?;
    let d: Value = serde_json::from_str(&text)
        .map_err(|_| "Senkuro вернул не данные, а заглушку (антибот или сбой)".to_string())?;
    if d.get("errors").and_then(|e| e.as_array()).map(|a| !a.is_empty()) == Some(true) {
        return Err("Senkuro отклонил запрос".into());
    }
    Ok(d.get("data").cloned().unwrap_or(Value::Null))
}

fn senkuro_title_of(titles: &Value, lang: &str) -> String {
    titles
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|t| t.get("lang").map(|l| s(l)) == Some(lang.to_string()))
        })
        .map(|t| s(&t["content"]))
        .unwrap_or_default()
}

fn parse_senkuro(m: &Value) -> Option<Manga> {
    let slug = s(&m["slug"]);
    if slug.is_empty() {
        return None;
    }
    let title_ru = senkuro_title_of(&m["titles"], "RU");
    let title_en = senkuro_title_of(&m["titles"], "EN");
    let title = if !title_ru.is_empty() {
        title_ru
    } else if !title_en.is_empty() {
        title_en.clone()
    } else {
        slug.clone()
    };
    let mut tags = Vec::new();
    let type_ru = match s(&m["type"]).as_str() {
        "MANGA" => "Манга",
        "MANHWA" => "Манхва",
        "MANHUA" => "Маньхуа",
        "COMICS" | "OEL" | "OEL_MANGA" => "Комикс",
        _ => "",
    };
    if !type_ru.is_empty() {
        tags.push(type_ru.to_string());
    }
    if let Some(labels) = m["labels"].as_array() {
        for l in labels {
            let name = {
                let ru = senkuro_title_of(&l["titles"], "RU");
                if ru.is_empty() {
                    senkuro_title_of(&l["titles"], "EN")
                } else {
                    ru
                }
            };
            if !name.is_empty() && !tags.contains(&name) {
                tags.push(name);
            }
        }
    }
    let status = match s(&m["status"]).as_str() {
        "ONGOING" | "ANNOUNCED" => "ongoing",
        "FINISHED" | "COMPLETED" => "completed",
        "HIATUS" => "hiatus",
        "CANCELLED" => "cancelled",
        _ => "",
    };
    Some(Manga {
        id: format!("senkuro:{slug}"),
        source: "senkuro".into(),
        slug,
        alt_title: if title_en != title { title_en } else { String::new() },
        title,
        cover: s(&m["cover"]["original"]["url"]),
        status: status.into(),
        tags,
        last_chapter: {
            let c = m["chapters"].as_i64().unwrap_or(0);
            if c > 0 { c.to_string() } else { String::new() }
        },
        ..Default::default()
    })
}

fn senkuro_catalog(q: &str, cursor: Option<&str>) -> Result<CatalogPage, String> {
    let (args, vars) = if q.is_empty() {
        (
            "first: 24, orderBy: { field: VIEWS, direction: DESC }".to_string(),
            json!({ "after": cursor }),
        )
    } else {
        (
            "first: 24, search: $search".to_string(),
            json!({ "search": q, "after": cursor }),
        )
    };
    let query = format!(
        "query({}$after: String) {{ mangas({args}, after: $after) \
         {{ edges {{ node {{ {SENKURO_FIELDS} }} }} \
         pageInfo {{ hasNextPage endCursor }} }} }}",
        if q.is_empty() { "" } else { "$search: String, " }
    );
    let d = senkuro_gql(&query, vars)?;
    let conn = &d["mangas"];
    let items = conn["edges"]
        .as_array()
        .map(|edges| {
            edges
                .iter()
                .filter_map(|e| parse_senkuro(&e["node"]))
                .collect()
        })
        .unwrap_or_default();
    Ok(CatalogPage {
        items,
        has_next: conn["pageInfo"]["hasNextPage"].as_bool().unwrap_or(false),
        cursor: conn["pageInfo"]["endCursor"]
            .as_str()
            .map(|x| x.to_string()),
    })
}

fn senkuro_title(manga: &Manga) -> Result<Manga, String> {
    let query = format!(
        "query($slug: String) {{ manga(slug: $slug) {{ {SENKURO_FIELDS} \
         labels {{ titles {{ lang content }} }} }} }}"
    );
    let d = senkuro_gql(&query, json!({ "slug": manga.slug }))?;
    let mut parsed = parse_senkuro(&d["manga"]).ok_or("Senkuro не отдал карточку")?;
    if parsed.cover.is_empty() {
        parsed.cover = manga.cover.clone();
    }
    Ok(parsed)
}

fn senkuro_chapter_numeric_id(node_id: &str) -> Option<String> {
    // base64("MANGA_CHAPTER:<id>"), возможно urlsafe без паддинга.
    let b64: String = node_id
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            _ => c,
        })
        .collect();
    let bytes = base64_decode(&b64)?;
    let text = String::from_utf8(bytes).ok()?;
    let num = text.split(':').nth(1)?;
    if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
        Some(num.to_string())
    } else {
        None
    }
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input.bytes().filter(|&b| b != b'=').collect();
    let mut out = Vec::new();
    for chunk in clean.chunks(4) {
        if chunk.len() < 2 {
            return None;
        }
        let mut acc: u32 = 0;
        for (i, &c) in chunk.iter().enumerate() {
            acc |= val(c)? << (18 - 6 * i);
        }
        out.push((acc >> 16) as u8);
        if chunk.len() > 2 {
            out.push((acc >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(acc as u8);
        }
    }
    Some(out)
}

fn senkuro_chapters(manga: &Manga) -> Result<Vec<Chapter>, String> {
    let d = senkuro_gql(
        "query($slug: String) { manga(slug: $slug) { branches { id lang chapters } } }",
        json!({ "slug": manga.slug }),
    )?;
    let branches: Vec<&Value> = d["manga"]["branches"]
        .as_array()
        .map(|a| a.iter().filter(|b| !s(&b["id"]).is_empty()).collect())
        .unwrap_or_default();
    let branch = branches
        .iter()
        .find(|b| s(&b["lang"]) == "RU" && b["chapters"].as_i64().unwrap_or(0) > 0)
        .copied()
        .or_else(|| {
            branches
                .iter()
                .max_by_key(|b| b["chapters"].as_i64().unwrap_or(0))
                .copied()
        });
    let Some(branch) = branch else {
        return Ok(Vec::new());
    };
    let branch_id = s(&branch["id"]);
    let lang = s(&branch["lang"]).to_lowercase();
    let mut chapters = Vec::new();
    let mut after: Option<String> = None;
    for _ in 0..20 {
        let page = senkuro_gql(
            "query($branchId: ID, $after: String) { mangaChapters(branchId: $branchId, \
             first: 100, after: $after) { edges { node { id number name volume \
             createdAt } } pageInfo { hasNextPage endCursor } } }",
            json!({ "branchId": branch_id, "after": after }),
        )?;
        let conn = &page["mangaChapters"];
        if let Some(edges) = conn["edges"].as_array() {
            for e in edges {
                let n = &e["node"];
                let Some(numeric) = senkuro_chapter_numeric_id(&s(&n["id"])) else {
                    continue;
                };
                chapters.push(Chapter {
                    id: format!("senkuro:{numeric}"),
                    source: "senkuro".into(),
                    number: s(&n["number"]),
                    volume: s(&n["volume"]),
                    title: s(&n["name"]),
                    lang: lang.clone(),
                    group: "Senkuro".into(),
                    ..Default::default()
                });
            }
        }
        if !conn["pageInfo"]["hasNextPage"].as_bool().unwrap_or(false) {
            break;
        }
        after = conn["pageInfo"]["endCursor"].as_str().map(|x| x.to_string());
    }
    chapters.sort_by(|a, b| a.id.cmp(&b.id));
    chapters.dedup_by(|a, b| a.id == b.id);
    chapters.sort_by(chapter_sort);
    Ok(chapters)
}

fn senkuro_pages(chapter: &Chapter) -> Result<Vec<String>, String> {
    let numeric = chapter.id.trim_start_matches("senkuro:");
    let d = senkuro_gql(
        "query($slug: String) { mangaChapter(slug: $slug) { pages { number \
         image { original { url } } } } }",
        json!({ "slug": numeric }),
    )?;
    let mut pages: Vec<(i64, String)> = d["mangaChapter"]["pages"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|p| {
                    (
                        p["number"].as_i64().unwrap_or(0),
                        s(&p["image"]["original"]["url"]),
                    )
                })
                .filter(|(_, u)| u.starts_with("http"))
                .collect()
        })
        .unwrap_or_default();
    pages.sort_by_key(|(n, _)| *n);
    let urls: Vec<String> = pages.into_iter().map(|(_, u)| u).collect();
    if urls.is_empty() {
        return Err("Senkuro не отдал страницы главы".into());
    }
    Ok(urls)
}

/* ---------------- MangaDex ---------------- */

const MANGADEX_API: &str = "https://api.mangadex.org";

fn pick_lang(obj: &Value, pref: &[&str]) -> String {
    if let Some(map) = obj.as_object() {
        for l in pref {
            if let Some(v) = map.get(*l).and_then(|v| v.as_str()) {
                if !v.is_empty() {
                    return v.to_string();
                }
            }
        }
        for v in map.values() {
            if let Some(v) = v.as_str() {
                if !v.is_empty() {
                    return v.to_string();
                }
            }
        }
    }
    String::new()
}

fn parse_mangadex(m: &Value) -> Option<Manga> {
    let id = s(&m["id"]);
    if id.is_empty() {
        return None;
    }
    let a = &m["attributes"];
    let mut alt_ru = String::new();
    let mut alt_en = String::new();
    if let Some(alts) = a["altTitles"].as_array() {
        for t in alts {
            if let Some(map) = t.as_object() {
                for (k, v) in map {
                    if k == "ru" && alt_ru.is_empty() {
                        alt_ru = s(v);
                    }
                    if k == "en" && alt_en.is_empty() {
                        alt_en = s(v);
                    }
                }
            }
        }
    }
    let title = if !alt_ru.is_empty() {
        alt_ru
    } else {
        let t = pick_lang(&a["title"], &["en", "ja-ro", "ko-ro"]);
        if t.is_empty() {
            alt_en.clone()
        } else {
            t
        }
    };
    let mut cover = String::new();
    if let Some(rels) = m["relationships"].as_array() {
        for r in rels {
            if s(&r["type"]) == "cover_art" {
                let file = s(&r["attributes"]["fileName"]);
                if !file.is_empty() {
                    cover = format!(
                        "https://uploads.mangadex.org/covers/{}/{}.512.jpg",
                        enc(&id),
                        enc(&file)
                    );
                }
            }
        }
    }
    let tags = a["tags"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|t| pick_lang(&t["attributes"]["name"], &["en"]))
                .filter(|t| !t.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Some(Manga {
        id: id.clone(),
        source: "mangadex".into(),
        slug: id,
        alt_title: if alt_en != title { alt_en } else { String::new() },
        title: if title.is_empty() {
            "Без названия".into()
        } else {
            title
        },
        cover,
        desc: pick_lang(&a["description"], &["ru", "en"]),
        status: s(&a["status"]),
        year: a["year"].as_i64(),
        tags,
        last_chapter: s(&a["lastChapter"]),
        ..Default::default()
    })
}

fn mangadex_catalog(q: &str, page: u32) -> Result<CatalogPage, String> {
    let offset = (page.saturating_sub(1)) * 24;
    let mut url = format!(
        "{MANGADEX_API}/manga?limit=24&offset={offset}&includes[]=cover_art\
         &contentRating[]=safe&contentRating[]=suggestive\
         &hasAvailableChapters=true&availableTranslatedLanguage[]=ru\
         &order[followedCount]=desc"
    );
    if !q.is_empty() {
        url.push_str(&format!("&title={}", enc(q)));
    }
    let d = get_json(&url, "MangaDex")?;
    let items: Vec<Manga> = d["data"]
        .as_array()
        .map(|arr| arr.iter().filter_map(parse_mangadex).collect())
        .unwrap_or_default();
    let total = d["total"].as_i64().unwrap_or(0);
    Ok(CatalogPage {
        has_next: (offset as i64) + (items.len() as i64) < total && !items.is_empty(),
        items,
        cursor: None,
    })
}

fn mangadex_chapters(manga: &Manga) -> Result<Vec<Chapter>, String> {
    let mut all: Vec<Value> = Vec::new();
    let mut offset = 0usize;
    loop {
        let url = format!(
            "{MANGADEX_API}/manga/{}/feed?limit=500&offset={offset}\
             &order[chapter]=asc&includes[]=scanlation_group\
             &translatedLanguage[]=ru&translatedLanguage[]=en\
             &contentRating[]=safe&contentRating[]=suggestive\
             &contentRating[]=erotica",
            enc(&manga.id)
        );
        let d = match get_json(&url, "MangaDex") {
            Ok(d) => d,
            Err(e) => {
                if all.is_empty() {
                    return Err(e);
                }
                break;
            }
        };
        let total = d["total"].as_i64().unwrap_or(0) as usize;
        let batch = d["data"].as_array().cloned().unwrap_or_default();
        let batch_len = batch.len();
        all.extend(batch);
        offset += batch_len;
        if batch_len == 0 || offset >= total || offset >= 10000 {
            break;
        }
    }
    // Дедуп по (том, номер, язык), русский перевод предпочитаем при сортировке.
    let mut seen = std::collections::HashSet::new();
    let mut chapters = Vec::new();
    for c in &all {
        let a = &c["attributes"];
        let pages = a["pages"].as_i64().unwrap_or(0);
        if pages <= 0 || !a["externalUrl"].is_null() {
            continue;
        }
        let number = s(&a["chapter"]);
        let volume = s(&a["volume"]);
        let lang = s(&a["translatedLanguage"]);
        let key = if number.is_empty() {
            format!("oneshot|{}", s(&c["id"]))
        } else {
            format!("{volume}|{number}|{lang}")
        };
        if !seen.insert(key) {
            continue;
        }
        let mut group = String::new();
        if let Some(rels) = c["relationships"].as_array() {
            for r in rels {
                if s(&r["type"]) == "scanlation_group" {
                    group = s(&r["attributes"]["name"]);
                }
            }
        }
        chapters.push(Chapter {
            id: s(&c["id"]),
            source: "mangadex".into(),
            number,
            volume,
            title: s(&a["title"]),
            lang,
            pages,
            group,
            ..Default::default()
        });
    }
    chapters.sort_by(|a, b| {
        chapter_sort(a, b).then_with(|| a.lang.cmp(&b.lang))
    });
    Ok(chapters)
}

fn mangadex_pages(chapter: &Chapter) -> Result<Vec<String>, String> {
    let url = format!("{MANGADEX_API}/at-home/server/{}", enc(&chapter.id));
    let d = get_json(&url, "MangaDex")?;
    let base = s(&d["baseUrl"]);
    let hash = s(&d["chapter"]["hash"]);
    let files = d["chapter"]["data"].as_array().cloned().unwrap_or_default();
    if base.is_empty() || hash.is_empty() || files.is_empty() {
        return Err("MangaDex не отдал страницы главы".into());
    }
    Ok(files
        .iter()
        .map(|f| format!("{base}/data/{hash}/{}", s(f)))
        .collect())
}

/* ---------------- MangaLib ---------------- */

const LIB_API: &str = "https://api.cdnlibs.org/api";
const LIB_API_FALLBACK: &str = "https://api2.mangalib.me/api";
const LIB_IMG: &str = "https://img3.cdnlibs.org";

fn lib_api(path: &str) -> Result<Value, String> {
    match get_json(&format!("{LIB_API}{path}"), "MangaLib") {
        Ok(v) => Ok(v),
        Err(e) => {
            if e.contains("404") {
                Err(e)
            } else {
                get_json(&format!("{LIB_API_FALLBACK}{path}"), "MangaLib")
            }
        }
    }
}

fn lib_text(value: &Value) -> String {
    match value {
        Value::String(x) => {
            // Срезаем HTML-теги грубо, как в рабочей версии.
            let mut out = String::new();
            let mut in_tag = false;
            for c in x.chars() {
                match c {
                    '<' => in_tag = true,
                    '>' => {
                        in_tag = false;
                        out.push(' ');
                    }
                    _ if !in_tag => out.push(c),
                    _ => {}
                }
            }
            out.split_whitespace().collect::<Vec<_>>().join(" ")
        }
        Value::Object(_) => {
            fn walk(node: &Value, out: &mut Vec<String>) {
                if s(&node["type"]) == "text" {
                    let t = s(&node["text"]);
                    if !t.is_empty() {
                        out.push(t);
                    }
                    return;
                }
                if let Some(content) = node["content"].as_array() {
                    for child in content {
                        walk(child, out);
                    }
                }
            }
            let mut parts = Vec::new();
            walk(value, &mut parts);
            parts.join(" ")
        }
        _ => String::new(),
    }
}

fn parse_lib(m: &Value) -> Option<Manga> {
    let slug = {
        let slug_url = s(&m["slug_url"]);
        if !slug_url.is_empty() {
            slug_url
        } else {
            format!("{}--{}", s(&m["id"]), s(&m["slug"]))
        }
    };
    if slug.is_empty() || slug == "--" {
        return None;
    }
    let mut cover = {
        let c = &m["cover"];
        let raw = [s(&c["default"]), s(&c["md"]), s(&c["thumbnail"])]
            .into_iter()
            .find(|x| !x.is_empty())
            .unwrap_or_default();
        if let Some(rest) = raw.strip_prefix("//") {
            format!("https://{rest}")
        } else if raw.starts_with('/') {
            format!("https://mangalib.me{raw}")
        } else {
            raw
        }
    };
    if cover.is_empty() {
        cover = String::new();
    }
    let title = [s(&m["rus_name"]), s(&m["name"]), s(&m["eng_name"])]
        .into_iter()
        .find(|x| !x.is_empty())
        .unwrap_or_else(|| "Без названия".into());
    let alt_title = [s(&m["eng_name"]), s(&m["name"])]
        .into_iter()
        .find(|x| !x.is_empty() && *x != title)
        .unwrap_or_default();
    let status_label = s(&m["status"]["label"]).to_lowercase();
    let status = if status_label.contains("онгоинг") || status_label.contains("процессе") {
        "ongoing"
    } else if status_label.contains("заверш") {
        "completed"
    } else if status_label.contains("приостанов") {
        "hiatus"
    } else if status_label.contains("прекращ") || status_label.contains("закрыт") {
        "cancelled"
    } else {
        ""
    };
    let mut tags: Vec<String> = Vec::new();
    let type_label = s(&m["type"]["label"]);
    if !type_label.is_empty() {
        tags.push(type_label);
    }
    for key in ["genres", "tags"] {
        if let Some(arr) = m[key].as_array() {
            for g in arr {
                let name = s(&g["name"]);
                if !name.is_empty() && !tags.contains(&name) {
                    tags.push(name);
                }
            }
        }
    }
    let mut authors: Vec<String> = Vec::new();
    for key in ["authors", "artists"] {
        if let Some(arr) = m[key].as_array() {
            for a in arr {
                let name = {
                    let ru = s(&a["rus_name"]);
                    if ru.is_empty() { s(&a["name"]) } else { ru }
                };
                if !name.is_empty() && !authors.contains(&name) {
                    authors.push(name);
                }
            }
        }
    }
    let year = {
        let raw = format!("{} {}", s(&m["releaseDate"]), s(&m["releaseDateString"]));
        raw.split(|c: char| !c.is_ascii_digit())
            .find(|p| p.len() == 4)
            .and_then(|p| p.parse::<i64>().ok())
    };
    let uploaded = m["items_count"]["uploaded"].as_i64().unwrap_or(0);
    Some(Manga {
        id: format!("lib:{slug}"),
        source: "mangalib".into(),
        slug,
        title,
        alt_title,
        cover,
        desc: lib_text(&m["summary"]),
        status: status.into(),
        year,
        tags,
        authors,
        last_chapter: if uploaded > 0 {
            uploaded.to_string()
        } else {
            String::new()
        },
        ..Default::default()
    })
}

fn lib_catalog(q: &str, page: u32) -> Result<CatalogPage, String> {
    let mut path = format!(
        "/manga?site_id[]=1&page={}&limit=24&sort_by=views",
        page.max(1)
    );
    if !q.is_empty() {
        path.push_str(&format!("&q={}", enc(q)));
    }
    let d = lib_api(&path)?;
    let items: Vec<Manga> = d["data"]
        .as_array()
        .map(|arr| arr.iter().filter_map(parse_lib).collect())
        .unwrap_or_default();
    Ok(CatalogPage {
        has_next: d["meta"]["has_next_page"].as_bool().unwrap_or(false),
        items,
        cursor: None,
    })
}

fn lib_title(manga: &Manga) -> Result<Manga, String> {
    let fields = [
        "summary", "genres", "tags", "authors", "artists", "eng_name",
        "otherNames", "releaseDate", "chap_count", "is_licensed",
    ];
    let qs = fields
        .iter()
        .map(|f| format!("fields[]={f}"))
        .collect::<Vec<_>>()
        .join("&");
    let d = lib_api(&format!("/manga/{}?{qs}", enc(&manga.slug)))?;
    let mut parsed = parse_lib(&d["data"]).ok_or("MangaLib не отдал карточку")?;
    if parsed.cover.is_empty() {
        parsed.cover = manga.cover.clone();
    }
    Ok(parsed)
}

fn lib_chapters(manga: &Manga) -> Result<Vec<Chapter>, String> {
    let d = lib_api(&format!("/manga/{}/chapters", enc(&manga.slug)))?;
    let mut chapters = Vec::new();
    if let Some(arr) = d["data"].as_array() {
        for c in arr {
            let branches = c["branches"].as_array().cloned().unwrap_or_default();
            let open = branches.iter().find(|b| {
                b["restricted_view"].is_null()
                    || b["restricted_view"]["is_open"].as_bool().unwrap_or(false)
            });
            let branch = open.or_else(|| branches.first());
            let locked = branch
                .map(|b| {
                    !b["restricted_view"].is_null()
                        && !b["restricted_view"]["is_open"].as_bool().unwrap_or(false)
                })
                .unwrap_or(false);
            let group = branch
                .and_then(|b| b["teams"].as_array().cloned())
                .map(|teams| {
                    teams
                        .iter()
                        .map(|t| s(&t["name"]))
                        .filter(|n| !n.is_empty())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let volume = {
                let v = s(&c["volume"]);
                if v.is_empty() { "1".into() } else { v }
            };
            let number = s(&c["number"]);
            chapters.push(Chapter {
                id: format!("lib:{}:{volume}:{number}", manga.slug),
                source: "mangalib".into(),
                number,
                volume,
                title: s(&c["name"]),
                lang: "ru".into(),
                group,
                branch_id: branch.and_then(|b| b["branch_id"].as_i64()),
                locked,
                ..Default::default()
            });
        }
    }
    chapters.sort_by(|a, b| a.id.cmp(&b.id));
    chapters.dedup_by(|a, b| a.id == b.id);
    chapters.sort_by(chapter_sort);
    Ok(chapters)
}

fn lib_pages(manga: &Manga, chapter: &Chapter) -> Result<Vec<String>, String> {
    let mut path = format!(
        "/manga/{}/chapter?number={}&volume={}",
        enc(&manga.slug),
        enc(&chapter.number),
        enc(if chapter.volume.is_empty() {
            "1"
        } else {
            &chapter.volume
        })
    );
    if let Some(branch_id) = chapter.branch_id {
        path.push_str(&format!("&branch_id={branch_id}"));
    }
    let d = lib_api(&path)?;
    let data = &d["data"];
    if !data["restricted_view"].is_null()
        && !data["restricted_view"]["is_open"].as_bool().unwrap_or(false)
    {
        return Err("Глава закрыта на MangaLib (платная или ранний доступ)".into());
    }
    let mut pages: Vec<(i64, String)> = data["pages"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|p| (p["slug"].as_i64().unwrap_or(0), s(&p["url"])))
                .filter(|(_, u)| !u.is_empty())
                .collect()
        })
        .unwrap_or_default();
    pages.sort_by_key(|(n, _)| *n);
    let urls: Vec<String> = pages
        .into_iter()
        .map(|(_, u)| {
            if u.starts_with("http://") || u.starts_with("https://") {
                u
            } else if let Some(rest) = u.strip_prefix("//") {
                format!("https://{rest}")
            } else {
                format!("{LIB_IMG}/{}", u.trim_start_matches('/'))
            }
        })
        .collect();
    if urls.is_empty() {
        return Err("MangaLib не отдал страницы главы".into());
    }
    Ok(urls)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alias_svinarnik() {
        assert_eq!(alias_query("senkuro", "Свинарник"), "dwaeji");
        assert_eq!(alias_query("mangalib", "pigpen"), "Свинарник");
        assert_eq!(alias_query("mangadex", "Dwaeji Uri"), "Pigpen");
        assert_eq!(alias_query("senkuro", "berserk"), "berserk");
    }

    #[test]
    fn senkuro_chapter_id() {
        // base64("MANGA_CHAPTER:12345")
        assert_eq!(
            senkuro_chapter_numeric_id("TUFOR0FfQ0hBUFRFUjoxMjM0NQ=="),
            Some("12345".to_string())
        );
        assert_eq!(senkuro_chapter_numeric_id("!!!"), None);
    }
}

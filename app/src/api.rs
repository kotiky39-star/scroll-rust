//! Источники манги: Senkuro, MangaDex, MangaLib, ReManga, Comick, Madara x3.
//! Форматы ответов — как в рабочей «Туши» (tush-reader/assets/www/app.js),
//! там они проверены вживую.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

pub const UA: &str = "Scroll/0.7 (Android; manga reader)";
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

pub const SOURCES: [&str; 8] = [
    "senkuro", "mangadex", "mangalib", "remanga", "comick",
    "madara:mangaread", "madara:manhuaplus", "madara:zazamanga",
];

pub fn source_label(source: &str) -> &'static str {
    match source {
        "local" => "С устройства",
        "senkuro" => "Senkuro",
        "mangalib" => "MangaLib",
        "remanga" => "ReManga",
        "comick" => "Comick",
        "madara:mangaread" => "MangaRead",
        "madara:manhuaplus" => "ManhuaPlus",
        "madara:zazamanga" => "ZazaManga",
        _ => "MangaDex",
    }
}

/// Жанр фильтра совпадает с тегами источника (RU/EN синонимы).
pub fn genre_matches(tags: &[String], genre: &str) -> bool {
    if genre.is_empty() { return true; }
    let syn: &[&str] = match genre {
        "Экшен" => &["экшен", "action", "боевик"],
        "Комедия" => &["комедия", "comedy"],
        "Драма" => &["драма", "drama"],
        "Фэнтези" => &["фэнтези", "fantasy"],
        "Романтика" => &["романтика", "romance"],
        "Ужасы" => &["ужасы", "horror", "триллер", "thriller"],
        "Повседневность" => &["повседневность", "slice of life"],
        "Приключения" => &["приключения", "adventure"],
        _ => &[genre],
    };
    tags.iter().any(|t| {
        let t = t.to_lowercase();
        syn.iter().any(|x| t.contains(x))
    })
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
            "mangalib" | "remanga" => "Свинарник".into(),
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
    let ru_source = matches!(label, "MangaLib" | "ReManga");
    match err {
        ureq::Error::Status(code, _) => match code {
            403 if ru_source => format!(
                "{label} закрыл доступ (403). Похоже, включён VPN: российские источники режут зарубежные IP. Отключи VPN для Scroll или добавь приложение в исключения, затем повтори."
            ),
            403 => format!(
                "{label} закрыл доступ (403) — антибот или геоблок. Попробуй другой источник кнопками ниже или повтори позже."
            ),
            404 => format!("{label}: не найдено (404). Тайтл мог быть удалён по лицензии — попробуй другой источник."),
            429 => format!("{label}: слишком много запросов (429), подожди минуту и повтори."),
            500..=599 => format!("{label}: ошибка на стороне источника, попробуй позже или открой скачанное."),
            _ => format!("{label} недоступен (HTTP {code}). Повтори или выбери другой источник."),
        },
        ureq::Error::Transport(t) => {
            let msg = t.to_string().to_lowercase();
            if msg.contains("timed out") || msg.contains("timeout") {
                format!("{label} не ответил вовремя: сеть медленная или сайт завис. Повтори; скачанные главы читаются офлайн.")
            } else if msg.contains("dns") || msg.contains("resolve") {
                "Нет сети или DNS не отвечает. Проверь соединение; скачанные главы доступны в библиотеке офлайн.".into()
            } else if msg.contains("certificate") || msg.contains("tls") || msg.contains("ssl") {
                format!(
                    "{label}: ошибка сертификата (TLS). Часто виноваты VPN, фильтрация сети или неверное время на телефоне. Отключи VPN для Scroll и повтори; проверку сертификата приложение не отключает."
                )
            } else if ru_source {
                format!("{label} недоступен. Если включён VPN, российские источники могут резать зарубежные IP — отключи VPN для Scroll и повтори.")
            } else {
                format!("{label} недоступен: сеть или источник не отвечают. Повтори или выбери другой источник.")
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
    // Только HTTPS наружу: URL приходят из ответов источников, http
    // поднимаем до https, всё остальное (file:, локальные схемы) режем.
    let url = if let Some(rest) = url.strip_prefix("http://") {
        format!("https://{rest}")
    } else if url.starts_with("https://") {
        url.to_string()
    } else {
        return Err("Источник отдал небезопасную ссылку на изображение".into());
    };
    let mut req = agent().get(&url);
    for (k, v) in headers_for(&url) {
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
    for (k, v) in headers_for(&url) {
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

/// Фильтры каталога. Сортировка — серверная у всех источников (параметры
/// из рабочей «Туши»); жанр — серверный у MangaDex/MangaLib/Madara;
/// статус и 18+ — только MangaDex. Остальное честно фильтруется локально
/// по загруженной странице в UI-слое, о чём написано в каталоге.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CatalogFilter {
    pub genre: String,
    pub status: String, // "" | ongoing | completed
    pub sort: i32,      // 0 популярные 1 обновления 2 новые 3 по названию
    pub adult: bool,    // показывать erotica (18+)
}
impl CatalogFilter {
    pub fn cache_key(&self) -> String {
        format!("{}|{}|{}|{}", self.genre, self.status, self.sort, self.adult)
    }
}

/// Подписи сортировок именно этого источника (серверные, из рабочей версии).
pub fn sort_labels(source: &str) -> &'static [&'static str] {
    match source {
        "senkuro" => &["Популярные", "По рейтингу", "Больше глав"],
        "mangalib" => &["Популярные", "Свежие главы", "Новые", "По рейтингу"],
        "remanga" | "comick" => &["Популярные", "Свежие главы"],
        s if s.starts_with("madara:") => {
            &["Популярные", "Свежие главы", "Новые", "По рейтингу"]
        }
        _ => &["Популярные", "Обновления", "Новые", "По названию"],
    }
}

/// Жанр применяет сам источник (не локальный срез страницы).
pub fn server_genre(source: &str) -> bool {
    source == "mangadex" || source == "mangalib" || source.starts_with("madara:")
}
/// Статус применяет сам источник.
pub fn server_status(source: &str) -> bool {
    source == "mangadex"
}
/// Сортировку применяет сам источник. В поиске Senkuro/ReManga/Madara
/// порядок задаёт поиск, а не сортировка — там честно сортируем локально.
pub fn server_sort(source: &str, searching: bool) -> bool {
    !(searching && (source == "senkuro" || source == "remanga" || source.starts_with("madara:")))
}

/// Проверка доступности всех источников параллельно (по кнопке в «Ещё»).
/// Лёгкий запрос каталога; время и честная причина отказа.
pub fn source_status() -> Vec<(String, Result<u128, String>)> {
    let handles: Vec<_> = SOURCES
        .iter()
        .map(|source| {
            let source = *source;
            std::thread::spawn(move || {
                let started = std::time::Instant::now();
                let result = catalog(source, "", 1, None)
                    .map(|page| {
                        if page.items.is_empty() {
                            Err("ответил пустым каталогом".to_string())
                        } else {
                            Ok(started.elapsed().as_millis())
                        }
                    })
                    .unwrap_or_else(Err);
                (source_label(source).to_string(), result)
            })
        })
        .collect();
    handles
        .into_iter()
        .map(|h| h.join().unwrap_or_else(|_| ("Источник".into(), Err("проверка упала".into()))))
        .collect()
}

/// page: 1-based для MangaLib, offset/24+1 для MangaDex; cursor — Senkuro.
pub fn catalog(
    source: &str,
    query: &str,
    page: u32,
    cursor: Option<&str>,
) -> Result<CatalogPage, String> {
    catalog_filtered(source, query, page, cursor, &CatalogFilter::default())
}

pub fn catalog_filtered(
    source: &str,
    query: &str,
    page: u32,
    cursor: Option<&str>,
    filter: &CatalogFilter,
) -> Result<CatalogPage, String> {
    let q = alias_query(source, query);
    match source {
        "senkuro" => senkuro_catalog(&q, cursor, filter),
        "mangalib" => lib_catalog(&q, page, filter),
        "remanga" => remanga_catalog(&q, page, filter),
        "comick" => comick_catalog(&q, page, filter),
        s if s.starts_with("madara:") => madara_catalog(s, &q, page, filter),
        _ => mangadex_catalog(&q, page, filter),
    }
}

/// lang_pref: 0 RU+EN, 1 только RU, 2 только EN. team_pref — предпочитаемая
/// команда перевода этого тайтла (пустая — любая, первая открытая).
/// Возвращает главы и все встреченные команды (для выбора в карточке).
pub fn chapters_with(
    manga: &Manga,
    lang_pref: u8,
    team_pref: &str,
) -> Result<(Vec<Chapter>, Vec<String>), String> {
    let list = match manga.source.as_str() {
        "senkuro" => senkuro_chapters(manga, lang_pref),
        "mangalib" => lib_chapters(manga, team_pref),
        "remanga" => remanga_chapters(manga, team_pref),
        "comick" => comick_chapters(manga, lang_pref, team_pref),
        s if s.starts_with("madara:") => madara_chapters(manga),
        _ => mangadex_chapters(manga, lang_pref, team_pref),
    }?;
    // Команды собираем из глав до дедупликации там, где адаптер их отдаёт
    // в каждой главе; для MangaDex/ReManga/Comick список шире результата —
    // адаптеры кладут все команды в thread-local через take_teams().
    let mut teams = take_teams();
    for c in &list {
        if !c.group.is_empty() && !teams.contains(&c.group) {
            teams.push(c.group.clone());
        }
    }
    teams.sort();
    Ok((list, teams))
}

pub fn chapters(manga: &Manga) -> Result<Vec<Chapter>, String> {
    chapters_with(manga, 0, "").map(|(list, _)| list)
}

thread_local! {
    static TEAMS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}
fn note_team(group: &str) {
    if group.is_empty() {
        return;
    }
    TEAMS.with(|t| {
        let mut t = t.borrow_mut();
        if !t.iter().any(|x| x == group) {
            t.push(group.to_string());
        }
    });
}
fn take_teams() -> Vec<String> {
    TEAMS.with(|t| std::mem::take(&mut *t.borrow_mut()))
}

/// Ссылка на тайтл (и главу, где источник даёт устойчивый адрес) для
/// «Поделиться». Локальные импорты ссылки не имеют.
pub fn share_link(manga: &Manga, chapter: Option<&Chapter>) -> Option<String> {
    let slug = if manga.slug.is_empty() { &manga.id } else { &manga.slug };
    let link = match manga.source.as_str() {
        "senkuro" => format!("https://senkuro.com/manga/{}", enc(slug)),
        "mangadex" => match chapter {
            Some(c) if !c.id.is_empty() => format!("https://mangadex.org/chapter/{}", enc(&c.id)),
            _ => format!("https://mangadex.org/title/{}", enc(&manga.id)),
        },
        "mangalib" => format!("https://mangalib.me/ru/manga/{}", enc(slug)),
        "remanga" => format!("https://remanga.org/manga/{}", enc(slug)),
        "comick" => format!("https://comick.io/comic/{}", enc(slug)),
        "madara:mangaread" => format!("https://www.mangaread.org/manga/{}/", enc(slug)),
        "madara:manhuaplus" => format!("https://manhuaplus.com/manga/{}/", enc(slug)),
        "madara:zazamanga" => format!("https://www.zazamanga.com/manga/{}", enc(slug)),
        _ => return None,
    };
    Some(link)
}

/// Обогащение карточки (описание/жанры/авторы), где источник отдаёт.
pub fn title_detail(manga: &Manga) -> Option<Manga> {
    match manga.source.as_str() {
        "senkuro" => senkuro_title(manga).ok(),
        "mangalib" => lib_title(manga).ok(),
        "remanga" => remanga_title(manga).ok(),
        "comick" => comick_title(manga).ok(),
        s if s.starts_with("madara:") => madara_title(manga).ok(),
        _ => None,
    }
}

pub fn page_urls(manga: &Manga, chapter: &Chapter) -> Result<Vec<String>, String> {
    match chapter.source.as_str() {
        "senkuro" => senkuro_pages(chapter),
        "mangalib" => lib_pages(manga, chapter),
        "remanga" => remanga_pages(chapter),
        "comick" => comick_pages(chapter),
        s if s.starts_with("madara:") => madara_pages(manga, chapter),
        _ => mangadex_pages(chapter),
    }
}

/* ---------------- Senkuro (GraphQL) ---------------- */

const SENKURO_API: &str = "https://api.senkuro.com/graphql";
const SENKURO_FIELDS: &str = "slug titles { lang content } status type rating score \
    chapters cover { original { url } } labels { titles { lang content } }";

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

fn senkuro_catalog(q: &str, cursor: Option<&str>, filter: &CatalogFilter) -> Result<CatalogPage, String> {
    let (args, vars) = if q.is_empty() {
        (
            format!(
                "first: 24, orderBy: {{ field: {}, direction: DESC }}",
                match filter.sort { 1 => "SCORE", 2 => "CHAPTERS", _ => "VIEWS" }
            ),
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

fn senkuro_chapters(manga: &Manga, lang_pref: u8) -> Result<Vec<Chapter>, String> {
    let d = senkuro_gql(
        "query($slug: String) { manga(slug: $slug) { branches { id lang chapters } } }",
        json!({ "slug": manga.slug }),
    )?;
    let branches: Vec<&Value> = d["manga"]["branches"]
        .as_array()
        .map(|a| a.iter().filter(|b| !s(&b["id"]).is_empty()).collect())
        .unwrap_or_default();
    let want = match lang_pref {
        2 => "EN",
        _ => "RU",
    };
    let branch = branches
        .iter()
        .find(|b| s(&b["lang"]) == want && b["chapters"].as_i64().unwrap_or(0) > 0)
        .copied()
        .or_else(|| {
            branches
                .iter()
                .find(|b| s(&b["lang"]) == "RU" && b["chapters"].as_i64().unwrap_or(0) > 0)
                .copied()
        })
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
    let mut authors: Vec<String> = Vec::new();
    if let Some(rels) = m["relationships"].as_array() {
        for r in rels {
            if matches!(s(&r["type"]).as_str(), "author" | "artist") {
                let name = s(&r["attributes"]["name"]);
                if !name.is_empty() && !authors.contains(&name) {
                    authors.push(name);
                }
            }
        }
    }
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
        authors,
        last_chapter: s(&a["lastChapter"]),
        ..Default::default()
    })
}

fn mangadex_tag_id(genre: &str) -> Option<String> {
    // Жанр -> UUID тега MangaDex: резолвим по живому списку тегов и кэшируем
    // на процесс, чтобы не хардкодить UUID и не ходить в сеть каждый раз.
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<std::collections::HashMap<String, String>>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    let mut guard = cache.lock().ok()?;
    if guard.is_none() {
        let d = get_json(&format!("{MANGADEX_API}/manga/tag"), "MangaDex").ok()?;
        let mut map = std::collections::HashMap::new();
        if let Some(arr) = d["data"].as_array() {
            for t in arr {
                let name = pick_lang(&t["attributes"]["name"], &["en"]).to_lowercase();
                if !name.is_empty() {
                    map.insert(name, s(&t["id"]));
                }
            }
        }
        *guard = Some(map);
    }
    let map = guard.as_ref()?;
    let syn: &[&str] = match genre {
        "Экшен" => &["action"],
        "Комедия" => &["comedy"],
        "Драма" => &["drama"],
        "Фэнтези" => &["fantasy"],
        "Романтика" => &["romance"],
        "Ужасы" => &["horror", "thriller"],
        "Повседневность" => &["slice of life"],
        "Приключения" => &["adventure"],
        _ => &[],
    };
    syn.iter().find_map(|name| map.get(*name).cloned())
}

fn mangadex_catalog(q: &str, page: u32, filter: &CatalogFilter) -> Result<CatalogPage, String> {
    let offset = (page.saturating_sub(1)) * 24;
    let order = match filter.sort {
        1 => "order[latestUploadedChapter]=desc",
        2 => "order[createdAt]=desc",
        3 => "order[title]=asc",
        _ => "order[followedCount]=desc",
    };
    let mut url = format!(
        "{MANGADEX_API}/manga?limit=24&offset={offset}&includes[]=cover_art\
         &includes[]=author&includes[]=artist\
         &contentRating[]=safe&contentRating[]=suggestive\
         &hasAvailableChapters=true&availableTranslatedLanguage[]=ru&{order}"
    );
    if filter.adult {
        url.push_str("&contentRating[]=erotica");
    }
    if matches!(filter.status.as_str(), "ongoing" | "completed" | "hiatus" | "cancelled") {
        url.push_str(&format!("&status[]={}", filter.status));
    }
    if !filter.genre.is_empty() {
        if let Some(tag) = mangadex_tag_id(&filter.genre) {
            url.push_str(&format!("&includedTags[]={}&includedTagsMode=AND", enc(&tag)));
        }
    }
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

fn mangadex_chapters(manga: &Manga, lang_pref: u8, team_pref: &str) -> Result<Vec<Chapter>, String> {
    let mut all: Vec<Value> = Vec::new();
    let mut offset = 0usize;
    loop {
        let langs = match lang_pref {
            1 => "&translatedLanguage[]=ru",
            2 => "&translatedLanguage[]=en",
            _ => "&translatedLanguage[]=ru&translatedLanguage[]=en",
        };
        let url = format!(
            "{MANGADEX_API}/manga/{}/feed?limit=500&offset={offset}\
             &order[chapter]=asc&includes[]=scanlation_group{langs}\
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
    // Дедуп по (том, номер, язык): предпочитаемая команда выигрывает,
    // иначе первая встреченная. Все команды запоминаем для выбора.
    let mut by_key: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut chapters: Vec<Chapter> = Vec::new();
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
        let mut group = String::new();
        if let Some(rels) = c["relationships"].as_array() {
            for r in rels {
                if s(&r["type"]) == "scanlation_group" {
                    group = s(&r["attributes"]["name"]);
                }
            }
        }
        note_team(&group);
        let chapter = Chapter {
            id: s(&c["id"]),
            source: "mangadex".into(),
            number,
            volume,
            title: s(&a["title"]),
            lang,
            pages,
            group,
            ..Default::default()
        };
        match by_key.get(&key) {
            Some(&i) => {
                if !team_pref.is_empty()
                    && chapter.group == team_pref
                    && chapters[i].group != team_pref
                {
                    chapters[i] = chapter;
                }
            }
            None => {
                by_key.insert(key, chapters.len());
                chapters.push(chapter);
            }
        }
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

static LIB_GENRES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> =
    std::sync::OnceLock::new();

/// ID жанра MangaLib по русскому названию из /constants (как в рабочей
/// версии: только site 1, без взрослых). Кэш на процесс; при сбое —
/// None, и жанр честно дофильтруется локально в UI.
fn lib_genre_id(genre: &str) -> Option<String> {
    let cache = LIB_GENRES.get_or_init(Default::default);
    if let Some(id) = cache.lock().ok()?.get(&genre.to_lowercase()).cloned() {
        return Some(id);
    }
    let d = lib_api("/constants?fields[]=genres").ok()?;
    let mut map = std::collections::HashMap::new();
    if let Some(all) = d["data"]["genres"].as_array() {
        for g in all {
            let sites = g["site_ids"].as_array();
            let ours = sites.is_some_and(|a| a.iter().any(|x| x.as_i64() == Some(1)));
            if ours && g["adult"].as_bool() != Some(true) {
                let name = s(&g["name"]).to_lowercase();
                let id = s(&g["id"]);
                if !name.is_empty() && !id.is_empty() {
                    map.insert(name, id);
                }
            }
        }
    }
    let found = map.get(&genre.to_lowercase()).cloned();
    if let Ok(mut guard) = cache.lock() {
        *guard = map;
    }
    found
}

fn lib_catalog(q: &str, page: u32, filter: &CatalogFilter) -> Result<CatalogPage, String> {
    let sort_by = match filter.sort {
        1 => "last_chapter_at",
        2 => "created_at",
        3 => "rate_avg",
        _ => "views",
    };
    let mut path = format!(
        "/manga?site_id[]=1&page={}&limit=24&sort_by={sort_by}",
        page.max(1)
    );
    if !q.is_empty() {
        path.push_str(&format!("&q={}", enc(q)));
    }
    if !filter.genre.is_empty() {
        if let Some(id) = lib_genre_id(&filter.genre) {
            path.push_str(&format!("&genres[]={}", enc(&id)));
        }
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

fn lib_chapters(manga: &Manga, team_pref: &str) -> Result<Vec<Chapter>, String> {
    let d = lib_api(&format!("/manga/{}/chapters", enc(&manga.slug)))?;
    let mut chapters = Vec::new();
    if let Some(arr) = d["data"].as_array() {
        for c in arr {
            let branches = c["branches"].as_array().cloned().unwrap_or_default();
            for b in &branches {
                if let Some(teams) = b["teams"].as_array() {
                    for t in teams {
                        note_team(&s(&t["name"]));
                    }
                }
            }
            let is_open = |b: &Value| {
                b["restricted_view"].is_null()
                    || b["restricted_view"]["is_open"].as_bool().unwrap_or(false)
            };
            let preferred = if team_pref.is_empty() {
                None
            } else {
                branches.iter().find(|b| {
                    is_open(b)
                        && b["teams"].as_array().is_some_and(|teams| {
                            teams.iter().any(|t| s(&t["name"]) == team_pref)
                        })
                })
            };
            let open = branches.iter().find(|b| is_open(b));
            let branch = preferred.or(open).or_else(|| branches.first());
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

/* ---------------- ReManga (api.remanga.org v2) ----------------
 * Формы — как в рабочей версии (проверены там вживую с телефона в РФ).
 * ID: манга remanga:{dir}, глава remanga:{chapterId}. */

const REMANGA_API: &str = "https://api.remanga.org/api";

fn remanga_cover(cover: &Value) -> String {
    let high = s(&cover["high"]);
    if high.is_empty() {
        return String::new();
    }
    if high.starts_with("http") {
        high
    } else {
        format!("https://remanga.org/{}", high.trim_start_matches('/'))
    }
}

fn parse_remanga(m: &Value) -> Option<Manga> {
    let dir = s(&m["dir"]);
    if dir.is_empty() {
        return None;
    }
    let main = s(&m["main_name"]);
    let secondary = s(&m["secondary_name"]);
    Some(Manga {
        id: format!("remanga:{dir}"),
        source: "remanga".into(),
        slug: dir.clone(),
        title: if main.is_empty() {
            if secondary.is_empty() { dir } else { secondary.clone() }
        } else {
            main.clone()
        },
        alt_title: if secondary != main { secondary } else { String::new() },
        cover: remanga_cover(&m["cover"]),
        ..Default::default()
    })
}

fn remanga_catalog(q: &str, page: u32, filter: &CatalogFilter) -> Result<CatalogPage, String> {
    let (url, search) = if q.is_empty() {
        (
            format!(
                "{REMANGA_API}/v2/search/catalog/?page={page}&count=24&ordering={}",
                if filter.sort == 1 { "-chapter_date" } else { "-views" }
            ),
            false,
        )
    } else {
        (
            format!("{REMANGA_API}/v2/search/?query={}&page={page}&count=24", enc(q)),
            true,
        )
    };
    let d = get_json(&url, "ReManga")?;
    let items: Vec<Manga> = d["results"]
        .as_array()
        .map(|a| a.iter().filter_map(parse_remanga).collect())
        .unwrap_or_default();
    let has_next = if search {
        let total = d["meta"]["total_pages"].as_i64().unwrap_or(0);
        if total > 0 {
            (page as i64) < total
        } else {
            items.len() >= 24
        }
    } else {
        !d["next"].is_null() && s(&d["next"]) != "null" && !s(&d["next"]).is_empty()
    };
    Ok(CatalogPage { items, has_next, cursor: None })
}

fn remanga_title_raw(dir: &str) -> Result<Value, String> {
    get_json(&format!("{REMANGA_API}/v2/titles/{}/", enc(dir)), "ReManga")
}

fn remanga_title(manga: &Manga) -> Result<Manga, String> {
    let d = remanga_title_raw(&manga.slug)?;
    let mut parsed = parse_remanga(&json!({
        "dir": manga.slug,
        "main_name": d["main_name"],
        "secondary_name": d["secondary_name"],
        "cover": d["cover"],
    }))
    .ok_or("ReManga не отдал карточку")?;
    if parsed.cover.is_empty() {
        parsed.cover = manga.cover.clone();
    }
    parsed.desc = lib_text(&d["description"]);
    parsed.status = match d["status"]["id"].as_i64().unwrap_or(0) {
        1 => "completed",
        2 => "ongoing",
        3 => "hiatus",
        4 | 5 => "cancelled",
        _ => "",
    }
    .into();
    let mut tags: Vec<String> = Vec::new();
    for key in ["genres", "categories"] {
        if let Some(arr) = d[key].as_array() {
            for g in arr {
                let name = s(&g["name"]);
                if !name.is_empty() && !tags.contains(&name) {
                    tags.push(name);
                }
            }
        }
    }
    parsed.tags = tags;
    Ok(parsed)
}

fn remanga_chapters(manga: &Manga, team_pref: &str) -> Result<Vec<Chapter>, String> {
    let title = remanga_title_raw(&manga.slug)?;
    let branches = title["branches"].as_array().cloned().unwrap_or_default();
    let mut by_key: std::collections::HashMap<String, Chapter> = Default::default();
    let mut branch_error: Option<String> = None;
    for branch in &branches {
        let branch_id = s(&branch["id"]);
        if branch_id.is_empty() {
            continue;
        }
        let publisher = s(&branch["publishers"][0]["name"]);
        let mut page = 1u32;
        loop {
            if page > 30 {
                break;
            }
            let url = format!(
                "{REMANGA_API}/v2/titles/chapters/?branch_id={}&ordering=-index&page={page}&count=100",
                enc(&branch_id)
            );
            let d = match get_json(&url, "ReManga") {
                Ok(d) => d,
                Err(e) => {
                    branch_error = Some(e);
                    break;
                }
            };
            let items = d["results"].as_array().cloned().unwrap_or_default();
            if items.is_empty() {
                break;
            }
            for item in &items {
                let locked = item["is_paid"].as_bool().unwrap_or(false)
                    && !item["is_bought"].as_bool().unwrap_or(false);
                let number = s(&item["chapter"]);
                let volume = s(&item["tome"]);
                let group = {
                    let g = s(&item["publishers"][0]["name"]);
                    if g.is_empty() { publisher.clone() } else { g }
                };
                let chapter = Chapter {
                    id: format!("remanga:{}", s(&item["id"])),
                    source: "remanga".into(),
                    number: number.clone(),
                    volume: volume.clone(),
                    title: s(&item["name"]),
                    lang: "ru".into(),
                    group,
                    locked,
                    ..Default::default()
                };
                let key = if number.is_empty() {
                    format!("oneshot|{}", chapter.id)
                } else {
                    format!("{volume}|{number}")
                };
                note_team(&chapter.group);
                match by_key.get(&key) {
                    Some(old)
                        if !(old.locked && !locked)
                            && !(!team_pref.is_empty()
                                && chapter.group == team_pref
                                && old.group != team_pref
                                && !locked) => {}
                    _ => {
                        by_key.insert(key, chapter);
                    }
                }
            }
            if d["next"].is_null() || s(&d["next"]) == "null" || s(&d["next"]).is_empty() {
                break;
            }
            page += 1;
        }
    }
    let mut chapters: Vec<Chapter> = by_key.into_values().collect();
    if chapters.is_empty() {
        if let Some(e) = branch_error {
            return Err(e);
        }
    }
    chapters.sort_by(chapter_sort);
    Ok(chapters)
}

fn remanga_pages(chapter: &Chapter) -> Result<Vec<String>, String> {
    let id = chapter.id.trim_start_matches("remanga:");
    let d = get_json(
        &format!("{REMANGA_API}/v2/titles/chapters/{}/", enc(id)),
        "ReManga",
    )?;
    let base = {
        let link = s(&d["server"]["link"]);
        let fallback = s(&d["server"]["fallback_link"]);
        if !link.is_empty() {
            link
        } else if !fallback.is_empty() {
            fallback
        } else {
            "https://img.reimg.org".into()
        }
    };
    let mut pages: Vec<(i64, String)> = Vec::new();
    if let Some(groups) = d["pages"].as_array() {
        for group in groups {
            if let Some(arr) = group.as_array() {
                for page in arr {
                    pages.push((page["id"].as_i64().unwrap_or(0), s(&page["link"])));
                }
            } else {
                pages.push((group["id"].as_i64().unwrap_or(0), s(&group["link"])));
            }
        }
    }
    pages.sort_by_key(|(id, _)| *id);
    let urls: Vec<String> = pages
        .into_iter()
        .map(|(_, link)| {
            if link.starts_with("http") {
                link
            } else if link.is_empty() {
                link
            } else {
                format!("{}/{}", base.trim_end_matches('/'), link.trim_start_matches('/'))
            }
        })
        .filter(|u| !u.is_empty())
        .collect();
    if urls.is_empty() {
        return Err(if chapter.locked {
            "Глава закрыта на ReManga (платная)".into()
        } else {
            "ReManga не отдал страницы главы".into()
        });
    }
    Ok(urls)
}

/* ---------------- Comick (api.comick.dev) ----------------
 * ID: манга comick:{hid} (slug в slug), глава comick:{chapterHid}.
 * Читалка Comick закрыта в 2025, API может отдавать заглушки —
 * честная ошибка вместо пустого экрана. */

const COMICK_API: &str = "https://api.comick.dev";

fn parse_comick(m: &Value) -> Option<Manga> {
    let hid = s(&m["hid"]);
    if hid.is_empty() {
        return None;
    }
    let title = s(&m["title"]);
    let mut alt = String::new();
    if let Some(titles) = m["md_titles"].as_array() {
        for t in titles {
            let name = s(&t["title"]);
            if s(&t["lang"]) == "ko-ro" && !name.is_empty() {
                alt = name;
                break;
            }
            if alt.is_empty() && !name.is_empty() && name != title {
                alt = name;
            }
        }
    }
    let cover = {
        let direct = s(&m["cover_url"]);
        if !direct.is_empty() {
            direct
        } else {
            let key = s(&m["md_covers"][0]["b2key"]);
            if key.is_empty() {
                String::new()
            } else {
                format!("https://meo.comick.pictures/{}", key.trim_start_matches('/'))
            }
        }
    };
    Some(Manga {
        id: format!("comick:{hid}"),
        source: "comick".into(),
        slug: s(&m["slug"]),
        title: if title.is_empty() { "Без названия".into() } else { title },
        alt_title: alt,
        cover,
        desc: s(&m["desc"]),
        status: match m["status"].as_i64().unwrap_or(0) {
            1 => "ongoing",
            2 => "completed",
            3 => "hiatus",
            4 => "cancelled",
            _ => "",
        }
        .into(),
        year: m["year"].as_i64(),
        last_chapter: s(&m["last_chapter"]),
        ..Default::default()
    })
}

fn comick_catalog(q: &str, page: u32, filter: &CatalogFilter) -> Result<CatalogPage, String> {
    let mut url = format!(
        "{COMICK_API}/v1.0/search?page={page}&limit=24&sort={}&tachiyomi=true",
        if filter.sort == 1 { "uploaded" } else { "follow" }
    );
    if !q.is_empty() {
        url.push_str(&format!("&q={}", enc(q)));
    }
    let d = get_json(&url, "Comick")?;
    let items: Vec<Manga> = d
        .as_array()
        .map(|a| a.iter().filter_map(parse_comick).collect())
        .unwrap_or_default();
    Ok(CatalogPage {
        has_next: items.len() >= 24,
        items,
        cursor: None,
    })
}

fn comick_hid(manga: &Manga) -> &str {
    manga.id.trim_start_matches("comick:")
}

fn comick_title(manga: &Manga) -> Result<Manga, String> {
    let key = if manga.slug.is_empty() { comick_hid(manga) } else { &manga.slug };
    let d = get_json(
        &format!("{COMICK_API}/comic/{}?tachiyomi=true", enc(key)),
        "Comick",
    )?;
    let comic = if d["comic"].is_object() { &d["comic"] } else { &d };
    let mut parsed = parse_comick(comic).unwrap_or_else(|| manga.clone());
    parsed.id = manga.id.clone();
    parsed.source = "comick".into();
    if parsed.slug.is_empty() {
        parsed.slug = manga.slug.clone();
    }
    if parsed.cover.is_empty() {
        parsed.cover = manga.cover.clone();
    }
    let mut tags: Vec<String> = Vec::new();
    for src in [&d["genres"], &comic["genres"]] {
        if let Some(arr) = src.as_array() {
            for g in arr {
                let name = s(&g["name"]);
                if !name.is_empty() && !tags.contains(&name) {
                    tags.push(name);
                }
            }
        }
    }
    parsed.tags = tags;
    Ok(parsed)
}

fn comick_chapters(manga: &Manga, lang_pref: u8, team_pref: &str) -> Result<Vec<Chapter>, String> {
    let mut last_error: Option<String> = None;
    let langs: &[&str] = match lang_pref {
        1 => &["ru"],
        2 => &["en"],
        _ => &["ru", "en"],
    };
    for lang in langs.iter().copied() {
        let url = format!(
            "{COMICK_API}/comic/{}/chapters?lang={lang}&limit=10000&page=1&tachiyomi=true",
            enc(comick_hid(manga))
        );
        let d = match get_json(&url, "Comick") {
            Ok(d) => d,
            Err(e) => {
                last_error = Some(e);
                continue;
            }
        };
        let list = d["chapters"].as_array().cloned().unwrap_or_default();
        if list.is_empty() {
            continue;
        }
        let mut by_key: std::collections::HashMap<String, Chapter> = Default::default();
        for c in &list {
            let hid = s(&c["hid"]);
            if hid.is_empty() {
                continue;
            }
            let number = s(&c["chap"]);
            let volume = s(&c["vol"]);
            let group = match &c["group_name"] {
                Value::Array(a) => a.iter().map(s).collect::<Vec<_>>().join(", "),
                v => s(v),
            };
            let chapter = Chapter {
                id: format!("comick:{hid}"),
                source: "comick".into(),
                number: number.clone(),
                volume: volume.clone(),
                title: s(&c["title"]),
                lang: {
                    let l = s(&c["lang"]);
                    if l.is_empty() { lang.into() } else { l }
                },
                group,
                ..Default::default()
            };
            let key = if number.is_empty() {
                format!("oneshot|{}", chapter.id)
            } else {
                format!("{volume}|{number}")
            };
            note_team(&chapter.group);
            match by_key.get(&key) {
                Some(old)
                    if !(!team_pref.is_empty()
                        && chapter.group == team_pref
                        && old.group != team_pref) => {}
                _ => {
                    by_key.insert(key, chapter);
                }
            }
        }
        let mut chapters: Vec<Chapter> = by_key.into_values().collect();
        chapters.sort_by(chapter_sort);
        return Ok(chapters);
    }
    match last_error {
        Some(e) => Err(e),
        None => Ok(Vec::new()),
    }
}

fn comick_pages(chapter: &Chapter) -> Result<Vec<String>, String> {
    let hid = chapter.id.trim_start_matches("comick:");
    let d = get_json(
        &format!("{COMICK_API}/chapter/{}?tachiyomi=true", enc(hid)),
        "Comick",
    )?;
    let images = if d["chapter"]["images"].is_array() {
        d["chapter"]["images"].clone()
    } else {
        d["images"].clone()
    };
    let urls: Vec<String> = images
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|img| match img {
                    Value::String(u) => u.clone(),
                    v => s(&v["url"]),
                })
                .map(|u| {
                    if u.starts_with("http") || u.is_empty() {
                        u
                    } else {
                        format!("https://meo.comick.pictures/{}", u.trim_start_matches('/'))
                    }
                })
                .filter(|u| !u.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if urls.is_empty() {
        return Err("Comick не отдал страницы главы (читалка Comick закрыта, API может не работать)".into());
    }
    Ok(urls)
}

/* ---------------- Madara (WordPress-тема: MangaRead, ManhuaPlus, ZazaManga) ----------------
 * Один HTML-парсер на три домена, структура как в рабочей версии.
 * ID: манга madara:{site}:{slug}, глава madara:{site}:{slug}:{chapterSlug}. */

fn madara_site(source: &str) -> Option<(&'static str, &'static str)> {
    match source {
        "madara:mangaread" => Some(("https://www.mangaread.org", "/")),
        "madara:manhuaplus" => Some(("https://manhuaplus.com", "/")),
        "madara:zazamanga" => Some(("https://www.zazamanga.com", "")),
        _ => None,
    }
}

fn get_text(url: &str, label: &str) -> Result<String, String> {
    let mut req = agent().get(url);
    for (k, v) in headers_for(&url) {
        req = req.set(k, v);
    }
    let resp = req.call().map_err(|e| human(&e, label))?;
    resp.into_string()
        .map_err(|_| format!("{label} вернул не страницу, а заглушку"))
}

fn html_unescape(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
}

fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    html_unescape(&out).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Значения атрибута attr="..." в порядке появления.
fn attr_values<'a>(html: &'a str, attr: &str) -> Vec<&'a str> {
    let needle = format!("{attr}=\"");
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find(&needle) {
        let after = &rest[pos + needle.len()..];
        if let Some(end) = after.find('"') {
            out.push(&after[..end]);
            rest = &after[end..];
        } else {
            break;
        }
    }
    out
}

fn attr_in_tag<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    let needle = format!("{attr}=\"");
    let pos = tag.find(&needle)?;
    let after = &tag[pos + needle.len()..];
    let end = after.find('"')?;
    Some(&after[..end])
}

/// Теги <img ...> целиком.
fn img_tags(html: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(pos) = rest.find("<img") {
        let after = &rest[pos..];
        match after.find('>') {
            Some(end) => {
                out.push(&after[..=end]);
                rest = &after[end..];
            }
            None => break,
        }
    }
    out
}

fn madara_slug_parts(href: &str) -> Option<(String, String)> {
    let path = href.split(['?', '#']).next().unwrap_or(href);
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    // ищем сегмент manga, дальше slug и необязательный chapterSlug
    let idx = parts.iter().position(|p| *p == "manga")?;
    let slug = parts.get(idx + 1)?;
    if matches!(*slug, "page" | "feed") {
        return None;
    }
    let chapter = parts.get(idx + 2).copied().unwrap_or("");
    Some((slug.to_string(), chapter.to_string()))
}

fn madara_genre_slug(genre: &str) -> Option<&'static str> {
    Some(match genre {
        "Экшен" => "action",
        "Комедия" => "comedy",
        "Драма" => "drama",
        "Фэнтези" => "fantasy",
        "Романтика" => "romance",
        "Ужасы" => "horror",
        "Повседневность" => "slice-of-life",
        "Приключения" => "adventure",
        _ => return None,
    })
}

fn madara_catalog(source: &str, q: &str, page: u32, filter: &CatalogFilter) -> Result<CatalogPage, String> {
    let (base, slash) = madara_site(source).ok_or("Неизвестный источник Madara")?;
    let label = source_label(source);
    let orderby = match filter.sort {
        1 => "latest",
        2 => "new-manga",
        3 => "rating",
        _ => "views",
    };
    let path = if q.is_empty() {
        // Жанр — серверная страница Madara /manga-genre/{slug}/.
        let root = match madara_genre_slug(&filter.genre) {
            Some(slug) => format!("/manga-genre/{slug}"),
            None => "/manga".to_string(),
        };
        if page > 1 {
            format!("{root}/page/{page}{slash}?m_orderby={orderby}")
        } else {
            format!("{root}{slash}?m_orderby={orderby}")
        }
    } else if page > 1 {
        format!("/page/{page}/?s={}&post_type=wp-manga", enc(q))
    } else {
        format!("/?s={}&post_type=wp-manga", enc(q))
    };
    let html = get_text(&format!("{base}{path}"), label)?;
    let lower = html.to_lowercase();
    if (lower.contains("captcha") || lower.contains("just a moment"))
        && !lower.contains("wp-manga")
    {
        return Err(format!("{label} недоступен: антибот-заглушка вместо каталога. Попробуй другой источник."));
    }
    // Карточки: ссылки /manga/{slug}/ + ближайшая картинка и текст ссылки.
    let mut order: Vec<String> = Vec::new();
    let mut by_slug: std::collections::HashMap<String, Manga> = Default::default();
    for href in attr_values(&html, "href") {
        let Some((slug, chapter)) = madara_slug_parts(href) else { continue };
        if !chapter.is_empty() {
            continue;
        }
        if !by_slug.contains_key(&slug) {
            order.push(slug.clone());
            by_slug.insert(
                slug.clone(),
                Manga {
                    id: format!("{source}:{slug}"),
                    source: source.into(),
                    slug: slug.clone(),
                    title: slug.replace('-', " "),
                    ..Default::default()
                },
            );
        }
    }
    // Обложки и названия из img alt рядом со ссылками: грубое, но рабочее —
    // первая картинка с alt, содержащим slug-слова, или по порядку карточек.
    let imgs = img_tags(&html);
    for slug in &order {
        let entry = by_slug.get_mut(slug).unwrap();
        let words: Vec<&str> = slug.split('-').filter(|w| w.len() > 2).collect();
        for tag in &imgs {
            let alt = attr_in_tag(tag, "alt").unwrap_or("");
            let alt_low = alt.to_lowercase();
            if !words.is_empty() && words.iter().all(|w| alt_low.contains(w)) {
                if entry.cover.is_empty() {
                    entry.cover = attr_in_tag(tag, "data-src")
                        .or_else(|| attr_in_tag(tag, "src"))
                        .unwrap_or("")
                        .to_string();
                }
                let clean = html_unescape(alt)
                    .replace(" on ZazaManga", "")
                    .replace(" on MangaRead", "")
                    .replace(" on ManhuaPlus", "");
                if clean.len() > 1 {
                    entry.title = clean.trim().to_string();
                }
                break;
            }
        }
    }
    let items: Vec<Manga> = order
        .into_iter()
        .filter_map(|slug| by_slug.remove(&slug))
        .filter(|m| !matches!(m.title.to_lowercase().as_str(), "top" | "new" | "latest" | "home"))
        .take(30)
        .collect();
    Ok(CatalogPage {
        has_next: items.len() >= 12,
        items,
        cursor: None,
    })
}

fn madara_detail_html(manga: &Manga) -> Result<String, String> {
    let (base, slash) = madara_site(&manga.source).ok_or("Неизвестный источник Madara")?;
    get_text(
        &format!("{base}/manga/{}{slash}", enc(&manga.slug)),
        source_label(&manga.source),
    )
}

fn madara_title(manga: &Manga) -> Result<Manga, String> {
    let html = madara_detail_html(manga)?;
    let mut parsed = manga.clone();
    if let Some(start) = html.find("<h1") {
        if let Some(gt) = html[start..].find('>') {
            let rest = &html[start + gt + 1..];
            if let Some(end) = rest.find("</h1>") {
                let title = strip_tags(&rest[..end]);
                if !title.is_empty() {
                    parsed.title = title;
                }
            }
        }
    }
    for tag in img_tags(&html) {
        let _ = tag;
        break;
    }
    if parsed.cover.is_empty() {
        if let Some(pos) = html.find("og:image") {
            let around = &html[pos..(pos + 400).min(html.len())];
            if let Some(content) = attr_in_tag(around, "content") {
                parsed.cover = content.to_string();
            }
        }
    }
    if let Some(pos) = html.find("summary__content") {
        let rest = &html[pos..];
        if let Some(gt) = rest.find('>') {
            let body = &rest[gt + 1..];
            let end = body.find("</div>").unwrap_or(body.len().min(2000));
            let desc = strip_tags(&body[..end]);
            if desc.len() > 20 {
                parsed.desc = desc;
            }
        }
    }
    // Жанры: ссылки /manga-genre/{genre}/
    let mut tags: Vec<String> = Vec::new();
    for href in attr_values(&html, "href") {
        if let Some(pos) = href.find("manga-genre/") {
            let genre = href[pos + 12..].trim_matches('/');
            if !genre.is_empty() {
                let name = genre.replace('-', " ");
                if !tags.contains(&name) {
                    tags.push(name);
                }
            }
        }
    }
    parsed.tags = tags;
    let lower = html.to_lowercase();
    parsed.status = if lower.contains("on going") || lower.contains("ongoing") {
        "ongoing"
    } else if lower.contains("completed") {
        "completed"
    } else if lower.contains("hiatus") {
        "hiatus"
    } else {
        ""
    }
    .into();
    Ok(parsed)
}

fn madara_chapters(manga: &Manga) -> Result<Vec<Chapter>, String> {
    let html = madara_detail_html(manga)?;
    let label = source_label(&manga.source);
    let mut by_slug: std::collections::HashMap<String, Chapter> = Default::default();
    for href in attr_values(&html, "href") {
        let Some((slug, chapter_slug)) = madara_slug_parts(href) else { continue };
        if slug != manga.slug || chapter_slug.is_empty() {
            continue;
        }
        // Номер из chapterSlug вида chapter-12-5 или chapter-12.5
        let number = chapter_slug
            .strip_prefix("chapter-")
            .map(|rest| {
                let raw: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
                    .collect();
                raw.trim_matches('-').replace('-', ".")
            })
            .unwrap_or_default();
        let special = ["prologue", "extra", "special", "oneshot"]
            .iter()
            .any(|w| chapter_slug.contains(w));
        if number.is_empty() && !special {
            continue;
        }
        by_slug.entry(chapter_slug.clone()).or_insert(Chapter {
            id: format!("{}:{}:{}", manga.source, manga.slug, chapter_slug),
            source: manga.source.clone(),
            number,
            title: if special { chapter_slug.replace('-', " ") } else { String::new() },
            lang: "en".into(),
            group: label.into(),
            ..Default::default()
        });
    }
    let mut chapters: Vec<Chapter> = by_slug.into_values().collect();
    chapters.sort_by(chapter_sort);
    Ok(chapters)
}

fn madara_pages(manga: &Manga, chapter: &Chapter) -> Result<Vec<String>, String> {
    let (base, slash) = madara_site(&chapter.source).ok_or("Неизвестный источник Madara")?;
    let label = source_label(&chapter.source);
    let parts: Vec<&str> = chapter.id.split(':').collect();
    let slug = if !manga.slug.is_empty() {
        manga.slug.clone()
    } else {
        parts.get(2).copied().unwrap_or("").to_string()
    };
    let chapter_slug = parts[3..].join(":");
    let html = get_text(
        &format!("{base}/manga/{}/{}{slash}", enc(&slug), enc(&chapter_slug)),
        label,
    )?;
    // Страницы — картинки внутри reading-content; если блока нет, все крупные img.
    let scope = match html.find("reading-content") {
        Some(pos) => &html[pos..],
        None => &html[..],
    };
    let mut urls: Vec<String> = Vec::new();
    for tag in img_tags(scope) {
        let url = attr_in_tag(tag, "data-src")
            .or_else(|| attr_in_tag(tag, "src"))
            .unwrap_or("")
            .trim()
            .to_string();
        if url.starts_with("http")
            && !url.contains("logo")
            && !url.contains("avatar")
            && !urls.contains(&url)
        {
            urls.push(url);
        }
    }
    if urls.is_empty() {
        return Err(format!("{label} не отдал страницы главы"));
    }
    Ok(urls)
}

/* ---------------- Автоподбор источника с главами ---------------- */

fn title_key(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// Ищет тот же тайтл в остальных источниках и проверяет наличие глав.
/// Возвращает варианты с главами, лучшие первыми. Параллельно по источникам.
pub fn find_alternatives(manga: &Manga) -> Vec<(Manga, usize)> {
    let query = if manga.alt_title.is_empty() {
        manga.title.clone()
    } else {
        manga.alt_title.clone()
    };
    let want = [title_key(&manga.title), title_key(&manga.alt_title)];
    let mut handles = Vec::new();
    for source in SOURCES {
        if source == manga.source {
            continue;
        }
        let query = query.clone();
        let want = want.clone();
        handles.push(std::thread::spawn(move || {
            let page = catalog(source, &query, 1, None).ok()?;
            // Лучшее совпадение названия; если точного нет — первый результат поиска.
            let best = page
                .items
                .iter()
                .max_by_key(|m| {
                    let keys = [title_key(&m.title), title_key(&m.alt_title)];
                    let mut score = 0;
                    for k in &keys {
                        if !k.is_empty() && want.contains(k) {
                            score += 10;
                        } else if !k.is_empty()
                            && want.iter().any(|w| !w.is_empty() && (k.contains(w.as_str()) || w.contains(k.as_str())))
                        {
                            score += 3;
                        }
                    }
                    score
                })
                .cloned()?;
            let count = chapters(&best)
                .map(|list| list.iter().filter(|c| !c.locked).count())
                .unwrap_or(0);
            if count > 0 {
                Some((best, count))
            } else {
                None
            }
        }));
    }
    let mut found: Vec<(Manga, usize)> = handles
        .into_iter()
        .filter_map(|h| h.join().ok().flatten())
        .collect();
    // Русские источники первыми, затем по числу глав.
    found.sort_by_key(|(m, count)| {
        let ru = matches!(m.source.as_str(), "senkuro" | "mangalib" | "remanga");
        (std::cmp::Reverse(ru), std::cmp::Reverse(*count))
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_filter_capabilities() {
        assert_eq!(sort_labels("senkuro").len(), 3);
        assert_eq!(sort_labels("remanga"), &["Популярные", "Свежие главы"]);
        assert_eq!(sort_labels("madara:zazamanga").len(), 4);
        assert!(server_genre("mangalib") && server_genre("madara:mangaread"));
        assert!(!server_genre("senkuro") && !server_genre("comick"));
        assert!(server_status("mangadex") && !server_status("mangalib"));
        assert!(server_sort("comick", true));
        assert!(!server_sort("senkuro", true) && server_sort("senkuro", false));
        assert_eq!(madara_genre_slug("Экшен"), Some("action"));
        assert_eq!(madara_genre_slug("Повседневность"), Some("slice-of-life"));
        assert_eq!(madara_genre_slug(""), None);
    }

    #[test]
    fn alias_svinarnik() {
        assert_eq!(alias_query("senkuro", "Свинарник"), "dwaeji");
        assert_eq!(alias_query("mangalib", "pigpen"), "Свинарник");
        assert_eq!(alias_query("mangadex", "Dwaeji Uri"), "Pigpen");
        assert_eq!(alias_query("senkuro", "berserk"), "berserk");
    }

    #[test]
    fn share_links() {
        let m = Manga {
            id: "abc".into(),
            source: "mangadex".into(),
            slug: "abc".into(),
            ..Default::default()
        };
        assert_eq!(share_link(&m, None).unwrap(), "https://mangadex.org/title/abc");
        let local = Manga { source: "local".into(), ..Default::default() };
        assert!(share_link(&local, None).is_none());
        let senkuro = Manga {
            source: "senkuro".into(),
            slug: "dwaejiuri".into(),
            ..Default::default()
        };
        assert_eq!(
            share_link(&senkuro, None).unwrap(),
            "https://senkuro.com/manga/dwaejiuri"
        );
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

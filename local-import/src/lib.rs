//! Offline import. Caller supplies a readable stream (e.g. Android content URI) and the
//! private imports directory. Archive names never select paths on disk. A successful
//! return publishes all pages together; failures leave previous books untouched.
use image::{ImageFormat, ImageReader};
use std::{
    cmp::Ordering,
    fmt,
    fs::{self, File},
    io::{self, BufReader, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::Builder;
use zip::ZipArchive;

const MIB: u64 = 1024 * 1024;
const MAX_INPUT: u64 = 1536 * MIB;
const MAX_PAGE: u64 = 40 * MIB;
const MAX_OUTPUT: u64 = 1536 * MIB;
const MAX_PAGES: usize = 2000;
const MAX_ENTRIES: usize = 20000;
const MAX_PIXELS: u64 = 48_000_000;

#[derive(Debug)]
pub enum ImportError {
    Io(io::Error),
    Format(&'static str),
    Limit(&'static str),
    Archive(zip::result::ZipError),
    Renderer(String),
}
impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "Ошибка чтения или записи: {e}"),
            Self::Format(s) | Self::Limit(s) => f.write_str(s),
            Self::Archive(_) => f.write_str("Не удалось прочитать ZIP/CBZ"),
            Self::Renderer(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for ImportError {}
impl From<io::Error> for ImportError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<zip::result::ZipError> for ImportError {
    fn from(e: zip::result::ZipError) -> Self {
        Self::Archive(e)
    }
}
#[derive(Debug, Clone)]
pub struct ImportedBook {
    pub id: String,
    pub title: String,
    pub pages: Vec<PathBuf>,
    pub byte_len: u64,
}

// Check the budget on each chunk, including streams whose eventual length is unknown.
fn copy_bounded(mut src: impl Read, mut dst: impl Write, limit: u64) -> Result<u64, ImportError> {
    let mut buffer = [0; 32 * 1024];
    let mut bytes = 0u64;
    loop {
        let n = match src.read(&mut buffer) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => other?,
        };
        if n == 0 {
            break;
        }
        if n as u64 > limit - bytes {
            return Err(ImportError::Limit("Файл превышает лимит импорта"));
        }
        dst.write_all(&buffer[..n])?;
        bytes += n as u64;
    }
    Ok(bytes)
}
fn page_ext(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "webp" | "gif" | "avif"
            )
        })
}
fn valid_page(file: &Path) -> Result<bool, ImportError> {
    let reader = ImageReader::new(BufReader::new(File::open(file)?)).with_guessed_format()?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Gif)
    ) {
        return Ok(false);
    }
    let Ok((w, h)) = reader.into_dimensions() else {
        return Ok(false);
    };
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(ImportError::Limit("Слишком большое разрешение страницы"));
    }
    // A readable header alone is not a readable page. Validate pixels once on the
    // worker using the same decoders as the reader, within a native memory budget.
    let mut validator =
        ImageReader::new(BufReader::new(File::open(file)?)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(96 * MIB);
    validator.limits(limits);
    validator
        .decode()
        .map_err(|_| ImportError::Format("Повреждённая или слишком большая страница"))?;
    Ok(true)
}
fn natur(a: &str, b: &str) -> Ordering {
    let a = a.to_lowercase();
    let b = b.to_lowercase();
    let a = a.as_bytes();
    let b = b.as_bytes();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let i0 = i;
            let j0 = j;
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1
            }
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1
            }
            let mut x = i0;
            let mut y = j0;
            while x + 1 < i && a[x] == b'0' {
                x += 1
            }
            while y + 1 < j && b[y] == b'0' {
                y += 1
            }
            let cmp = (i - x).cmp(&(j - y)).then_with(|| a[x..i].cmp(&b[y..j]));
            if cmp != Ordering::Equal {
                return cmp;
            }
        } else {
            let c = a[i].cmp(&b[j]);
            if c != Ordering::Equal {
                return c;
            }
            i += 1;
            j += 1;
        }
    }
    a[i..].cmp(&b[j..]).then(a.len().cmp(&b.len()))
}
/// A platform PDF renderer can emit one already-compressed JPEG/PNG per page.
/// The same byte/page/dimension budgets apply as for archives.
pub struct PageSink<'a> {
    dir: &'a Path,
    names: Vec<String>,
    bytes: u64,
}
impl PageSink<'_> {
    pub fn add_image(&mut self, src: impl Read) -> Result<bool, ImportError> {
        if self.names.len() >= MAX_PAGES {
            return Err(ImportError::Limit("В книге больше 2000 страниц"));
        }
        let name = format!("{:04}.img", self.names.len() + 1);
        let path = self.dir.join(&name);
        let mut f = File::create(&path)?;
        let n = copy_bounded(src, &mut f, MAX_PAGE.min(MAX_OUTPUT - self.bytes))?;
        drop(f);
        if !valid_page(&path)? {
            fs::remove_file(path)?;
            return Ok(false);
        }
        self.bytes += n;
        self.names.push(name);
        Ok(true)
    }
}
fn unpack(input: &Path, sink: &mut PageSink<'_>) -> Result<(), ImportError> {
    let mut zip = ZipArchive::new(BufReader::new(File::open(input)?))?;
    if zip.len() > MAX_ENTRIES {
        return Err(ImportError::Limit("Слишком много записей в архиве"));
    }
    let mut entries = Vec::new();
    let mut declared = 0u64;
    for i in 0..zip.len() {
        let e = zip.by_index_data(i)?;
        let name = e.name()?;
        let segments = name.split(['/', '\\']);
        if !e.is_file()
            || e.is_symlink()
            || e.enclosed_name().is_none()
            || segments
                .clone()
                .any(|s| s.starts_with('.') || s == "__MACOSX")
            || !page_ext(&name)
        {
            continue;
        }
        if e.encrypted() {
            return Err(ImportError::Format("Архив с паролем не поддерживается"));
        }
        if e.size() > MAX_PAGE {
            return Err(ImportError::Limit("Страница превышает 40 МиБ"));
        }
        declared = declared
            .checked_add(e.size())
            .filter(|n| *n <= MAX_OUTPUT)
            .ok_or(ImportError::Limit("Слишком большой объём страниц"))?;
        if entries.len() >= MAX_PAGES {
            return Err(ImportError::Limit("В книге больше 2000 страниц"));
        }
        entries.push((name.into_owned(), i));
    }
    entries.sort_by(|(a, ia), (b, ib)| natur(a, b).then(ia.cmp(ib)));
    for (_, i) in entries {
        sink.add_image(zip.by_index(i)?)?;
    }
    Ok(())
}
pub fn import_reader(
    root: &Path,
    display_name: &str,
    src: impl Read,
) -> Result<ImportedBook, ImportError> {
    import_reader_with_pdf(root, display_name, src, |_, _| {
        Err(ImportError::Format(
            "Для PDF нужен системный просмотрщик Android",
        ))
    })
}
pub fn import_reader_with_pdf(
    root: &Path,
    display_name: &str,
    src: impl Read,
    render: impl FnOnce(&Path, &mut PageSink<'_>) -> Result<(), ImportError>,
) -> Result<ImportedBook, ImportError> {
    fs::create_dir_all(root)?;
    let dst = Builder::new().prefix(".import-").tempdir_in(root)?;
    let spool = Builder::new().prefix(".input-").tempfile_in(root)?;
    copy_bounded(src, spool.as_file(), MAX_INPUT)?;
    let mut head = [0; 4];
    File::open(spool.path())?.read_exact(&mut head)?;
    let mut sink = PageSink {
        dir: dst.path(),
        names: Vec::new(),
        bytes: 0,
    };
    if &head[..2] == b"PK" {
        unpack(spool.path(), &mut sink)?
    } else if &head == b"%PDF" {
        render(spool.path(), &mut sink)?
    } else if !sink.add_image(File::open(spool.path())?)? {
        return Err(ImportError::Format(
            "Поддерживаются CBZ, ZIP, PDF, JPEG, PNG, GIF и WebP",
        ));
    }
    if sink.names.is_empty() {
        return Err(ImportError::Format("В книге нет поддерживаемых страниц"));
    }
    // Reserve a fresh, collision-free ID then atomically replace its empty directory with the completed staging directory.
    let finaldir = Builder::new().prefix("imp-").tempdir_in(root)?;
    let dest = finaldir.path().to_path_buf();
    let names = sink.names;
    let bytes = sink.bytes;
    fs::rename(dst.path(), &dest)?;
    let _ = finaldir.keep();
    let id = dest.file_name().unwrap().to_string_lossy().into_owned();
    let leaf = display_name.rsplit(['/', '\\']).next().unwrap_or("");
    let title = Path::new(leaf)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Импорт")
        .chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect::<String>();
    Ok(ImportedBook {
        id,
        title: if title.is_empty() {
            "Импорт".into()
        } else {
            title
        },
        pages: names.into_iter().map(|name| dest.join(name)).collect(),
        byte_len: bytes,
    })
}

#[cfg(feature = "android-documents")]
pub mod android;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};
    fn png(value: u8) -> Vec<u8> {
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2,
            2,
            image::Rgb([value, 0, 0]),
        ));
        let mut data = Cursor::new(Vec::new());
        image.write_to(&mut data, ImageFormat::Png).unwrap();
        data.into_inner()
    }
    fn book_archive(members: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in members {
            writer
                .start_file(
                    *name,
                    SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
                )
                .unwrap();
            writer.write_all(data).unwrap()
        }
        writer.finish().unwrap().into_inner()
    }
    #[test]
    fn imported_image_survives_and_names_never_become_paths() {
        let root = tempfile::tempdir().unwrap();
        let a = import_reader(root.path(), "../../Новое имя.png", png(1).as_slice()).unwrap();
        let b = import_reader(root.path(), "Новое имя.png", png(2).as_slice()).unwrap();
        assert_eq!(a.title, "Новое имя");
        assert_ne!(a.id, b.id);
        assert_eq!(fs::read(&a.pages[0]).unwrap(), png(1));
        assert_eq!(fs::read(&b.pages[0]).unwrap(), png(2));
        assert_eq!(a.byte_len, png(1).len() as u64);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2)
    }
    #[test]
    fn cbz_natural_sort_and_skip_hidden_or_nonimages() {
        let root = tempfile::tempdir().unwrap();
        let archive = book_archive(&[
            ("series/p10.png", png(10)),
            ("series/p2.png", png(2)),
            ("__MACOSX/._page.png", png(9)),
            ("notes.txt", b"hello".to_vec()),
            ("ignored.png", b"not an image".to_vec()),
        ]);
        let a = import_reader(root.path(), "m.cbz", archive.as_slice()).unwrap();
        assert_eq!(a.pages.len(), 2);
        assert_eq!(fs::read(&a.pages[0]).unwrap(), png(2));
        assert_eq!(fs::read(&a.pages[1]).unwrap(), png(10))
    }
    #[test]
    fn failed_import_rolls_back_preserving_old_books() {
        let root = tempfile::tempdir().unwrap();
        let old = import_reader(root.path(), "x.png", png(33).as_slice()).unwrap();
        let bad = book_archive(&[("notes.txt", b"hello".to_vec())]);
        assert!(import_reader(root.path(), "bad.cbz", bad.as_slice()).is_err());
        assert!(import_reader(root.path(), "wrong.pdf", b"%PDF-1.6...".as_slice()).is_err());
        assert!(import_reader(root.path(), "x.png", b"broken".as_slice()).is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        assert_eq!(fs::read(&old.pages[0]).unwrap(), png(33));
    }
    #[test]
    fn failed_pdf_midway_leaks_no_pages() {
        let root = tempfile::tempdir().unwrap();
        let result = import_reader_with_pdf(
            root.path(),
            "user.pdf",
            b"%PDF-1.7...".as_slice(),
            |_, sink| {
                assert!(sink.add_image(png(1).as_slice())?);
                Err(ImportError::Renderer("ошибка страницы".into()))
            },
        );
        assert!(result.is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0)
    }
    #[test]
    fn byte_budget_stops_even_unknown_length() {
        let mut data = Vec::new();
        assert!(copy_bounded(io::repeat(0).take(100), &mut data, 99).is_err());
        assert!(data.len() <= 99);
        assert_eq!(
            copy_bounded(io::repeat(1).take(99), Vec::new(), 99).unwrap(),
            99
        )
    }
    #[test]
    fn giant_digit_runs_sort_without_integer_overflow() {
        let big = "9".repeat(150);
        assert_eq!(
            natur(&format!("Page{big}.png"), "page20.png"),
            Ordering::Greater
        );
        assert_eq!(natur("p2", "p10"), Ordering::Less)
    }
    #[test]
    fn zip_only_publishes_ordinary_numbered_pages() {
        let root = tempfile::tempdir().unwrap();
        let stash = root.path().join("books");
        let bytes = book_archive(&[("../outside.png", png(8)), ("chapter/001.png", png(1))]);
        let book = import_reader(&stash, "album.zip", bytes.as_slice()).unwrap();
        assert_eq!(book.pages.len(), 1);
        assert_eq!(book.pages[0].file_name().unwrap(), "0001.img");
        assert!(!root.path().join("outside.png").exists());
        assert_eq!(fs::read(&book.pages[0]).unwrap(), png(1));
    }
    #[test]
    fn too_many_pages_leave_no_book() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for i in 0..=MAX_PAGES {
            writer.start_file(format!("p{i}.png"), opts).unwrap();
            writer.write_all(b"known").unwrap()
        }
        let data = writer.finish().unwrap().into_inner();
        assert!(matches!(
            import_reader(root.path(), "large.cbz", data.as_slice()),
            Err(ImportError::Limit(_))
        ));
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }
    #[test]
    fn truncated_raster_is_not_a_completed_book() {
        let root = tempfile::tempdir().unwrap();
        let original = png(2);
        let header = &original[..original.len() / 2];
        assert!(import_reader(root.path(), "bad.png", header).is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }
    #[test]
    fn fully_rendered_pdf_pages_return_in_document_order() {
        let root = tempfile::tempdir().unwrap();
        let result = import_reader_with_pdf(
            root.path(),
            "two.pdf",
            b"%PDF-test".as_slice(),
            |input, sink| {
                assert_eq!(fs::read(input).unwrap(), b"%PDF-test");
                assert!(sink.add_image(png(12).as_slice())?);
                assert!(sink.add_image(png(1).as_slice())?);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(result.pages.len(), 2);
        assert_eq!(fs::read(&result.pages[0]).unwrap(), png(12));
        assert_eq!(fs::read(&result.pages[1]).unwrap(), png(1));
    }
}

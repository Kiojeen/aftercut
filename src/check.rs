//! Decides whether one file is intact. Never writes to it.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use flate2::read::{MultiGzDecoder, ZlibDecoder};
use serde::Serialize;
use sha1::{Digest, Sha1};
use sha2::Sha256;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "verdict", content = "reason", rename_all = "lowercase")]
pub enum Verdict {
    /// Proven broken.
    Damaged(String),
    /// Odd, but there may be an innocent reason.
    Suspect(String),
    /// Its format was checked and holds together.
    Intact,
    /// No check exists for this kind of file.
    Unknown,
}
use Verdict::*;

const TEXT_LIMIT: u64 = 64 << 20;
const DB_LIMIT: u64 = 1 << 30;
const ZERO_RUN: usize = 512;

/// Names that are normally empty.
const EMPTY_IS_FINE: &[&str] = &["__init__.py", "py.typed", "LOCK", "lock", ".lock", ".nomedia", "CACHEDIR.TAG", ".hushlogin"];
/// Formats that cannot be zero bytes long.
const NEVER_EMPTY: &[&str] = &[
    "json", "png", "jpg", "jpeg", "gz", "zip", "jar", "apk", "docx", "xlsx", "pptx", "odt", "ods", "epub", "pdf",
];
const TEXT: &[&str] = &[
    "txt", "md", "toml", "yaml", "yml", "conf", "cfg", "ini", "rs", "c", "h", "cpp", "hpp", "cs", "py", "js", "mjs", "ts", "tsx",
    "jsx", "css", "html", "svelte", "vue", "lua", "sh", "bash", "zsh", "fish", "java", "kt", "kts", "gradle", "go", "rb", "php",
    "xml", "svg", "csv", "tsv", "sql", "desktop", "service", "gd", "tscn", "lock", "env", "properties", "json", "jsonl", "log",
];

pub fn check(path: &Path) -> io::Result<Verdict> {
    let size = fs::metadata(path)?.len();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let ext = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();

    if let Some(v) = git_file(path, size)? {
        return Ok(v);
    }
    if size == 0 {
        if path.iter().any(|p| p == ".git") {
            return Ok(Unknown); // Git keeps several empty bookkeeping files.
        }
        let normal = EMPTY_IS_FINE.contains(&&*name) || name.starts_with(".git") || name.contains("keep") || ext == "lock" || ext == "log";
        return Ok(match () {
            _ if normal || name.ends_with("-wal") || name.ends_with("-journal") => Intact,
            _ if NEVER_EMPTY.contains(&&*ext) => Damaged("the file is empty".into()),
            _ => Suspect("the file is empty".into()),
        });
    }
    if starts_with(path, b"SQLite format 3\0")? {
        return sqlite(path, size);
    }
    if zeros_at_start(path, size)? {
        // Some binary formats really do begin with zeros. Text and documents never do.
        let certain = TEXT.contains(&&*ext) || NEVER_EMPTY.contains(&&*ext);
        return Ok(if certain { Damaged("the contents were replaced by zeros".into()) } else { Suspect("begins with nothing but zeros".into()) });
    }
    // Images are often saved under the wrong extension, so go by content.
    if starts_with(path, b"\x89PNG\r\n\x1A\n")? {
        return ends_with(path, size, b"IEND\xAE\x42\x60\x82", size, "the image is cut short");
    }
    if starts_with(path, b"\xFF\xD8\xFF")? {
        return ends_with(path, size, b"\xFF\xD9", 1 << 16, "the image is cut short");
    }
    match &*ext {
        "json" | "jsonc" | "json5" if size <= TEXT_LIMIT => json(path, &ext),
        "jsonl" | "ndjson" if size <= TEXT_LIMIT => jsonl(path),
        "toml" if size <= TEXT_LIMIT => {
            let bytes = fs::read(path)?;
            if let Some(v) = zero_tail(&bytes) {
                return Ok(v);
            }
            Ok(match std::str::from_utf8(&bytes).ok().map(|s| s.parse::<toml::Table>()) {
                Some(Ok(_)) => Intact,
                Some(Err(e)) => Suspect(format!("not valid TOML: {}", e.message())),
                None => Damaged("not readable text".into()),
            })
        }
        "zip" | "jar" | "apk" | "docx" | "xlsx" | "pptx" | "odt" | "ods" | "epub" => zip_file(path),
        "gz" | "tgz" => Ok(drain(MultiGzDecoder::new(BufReader::new(File::open(path)?)), "gzip data is cut short or corrupt")),
        "pdf" => ends_with(path, size, b"%%EOF", 2048, "the document is cut short"),
        e if TEXT.contains(&e) && size <= TEXT_LIMIT => Ok(zero_tail(&fs::read(path)?).unwrap_or(Unknown)),
        _ => Ok(Unknown),
    }
}

fn starts_with(path: &Path, magic: &[u8]) -> io::Result<bool> {
    let mut head = Vec::new();
    File::open(path)?.take(magic.len() as u64).read_to_end(&mut head)?;
    Ok(head == magic)
}

/// Lost blocks read back as zeros, so an all-zero start (or whole file) is the classic sign.
fn zeros_at_start(path: &Path, size: u64) -> io::Result<bool> {
    let mut head = Vec::new();
    File::open(path)?.take(4096).read_to_end(&mut head)?;
    Ok((head.len() >= ZERO_RUN || head.len() as u64 == size) && head.iter().all(|b| *b == 0))
}

fn zero_tail(bytes: &[u8]) -> Option<Verdict> {
    let run = bytes.iter().rev().take_while(|b| **b == 0).count();
    if run >= ZERO_RUN {
        return Some(Damaged(format!("the last {run} bytes are zeros")));
    }
    let utf16 = bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]);
    let inner = !utf16 && bytes.split(|b| *b != 0).any(|z| z.len() >= ZERO_RUN);
    inner.then(|| Damaged("a block in the middle is zeros".into()))
}

fn json(path: &Path, ext: &str) -> io::Result<Verdict> {
    let bytes = fs::read(path)?;
    if let Some(v) = zero_tail(&bytes) {
        return Ok(v);
    }
    let Err(e) = serde_json::from_slice::<serde::de::IgnoredAny>(&bytes) else { return Ok(Intact) };
    let text = String::from_utf8_lossy(&bytes);
    if serde_json::from_str::<serde::de::IgnoredAny>(&strip_jsonc(text.trim_start_matches('\u{feff}'))).is_ok() {
        return Ok(Intact);
    }
    Ok(match e.is_eof() {
        true => Damaged("the JSON stops in the middle".into()),
        false if ext == "json5" => Unknown,
        false => Suspect(format!("not valid JSON: {e}")),
    })
}

fn jsonl(path: &Path) -> io::Result<Verdict> {
    let bytes = fs::read(path)?;
    if let Some(v) = zero_tail(&bytes) {
        return Ok(v);
    }
    let lines: Vec<&[u8]> = bytes.split(|b| *b == b'\n').filter(|l| !l.trim_ascii().is_empty()).collect();
    let bad = |l: &[u8]| serde_json::from_slice::<serde::de::IgnoredAny>(l).is_err();
    let count = lines.iter().filter(|l| bad(l)).count();
    Ok(match count {
        0 => Intact,
        1 if bad(lines[lines.len() - 1]) => Damaged("the last line is cut off (the rest is fine)".into()),
        n => Suspect(format!("{n} lines are not valid JSON")),
    })
}

/// Remove comments and trailing commas, which many config files allow.
fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some(s) = chars.next() {
                    out.push(s);
                    match s {
                        '\\' => out.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                chars.by_ref().find(|c| *c == '\n');
                out.push('\n');
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            '}' | ']' => {
                let kept = out.trim_end().len();
                if out[..kept].ends_with(',') {
                    out.replace_range(kept - 1.., "");
                }
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

/// Checked on a private copy: opening the original could replay its journal and change it.
fn sqlite(path: &Path, size: u64) -> io::Result<Verdict> {
    if size > DB_LIMIT {
        return Ok(Unknown);
    }
    let dir = tempfile::tempdir()?;
    let copy = dir.path().join("db");
    fs::copy(path, &copy)?;
    for suffix in ["-wal", "-journal"] {
        let side = |p: &Path| {
            let mut s = p.as_os_str().to_owned();
            s.push(suffix);
            std::path::PathBuf::from(s)
        };
        if side(path).exists() {
            fs::copy(side(path), side(&copy))?;
        }
    }
    let result = rusqlite::Connection::open(&copy)
        .and_then(|db| db.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0)));
    Ok(match result {
        Ok(s) if s == "ok" => Intact,
        Ok(s) => Damaged(format!("the database is corrupt: {}", s.lines().last().unwrap_or(""))),
        Err(e) => match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase) => Damaged(format!("the database is corrupt: {e}")),
            // For example, an extension this build does not have.
            _ => Unknown,
        },
    })
}

fn drain(mut r: impl Read, broken: &str) -> Verdict {
    match io::copy(&mut r, &mut io::sink()) {
        Ok(_) => Intact,
        Err(_) => Damaged(broken.into()),
    }
}

fn zip_file(path: &Path) -> io::Result<Verdict> {
    let Ok(mut z) = zip::ZipArchive::new(BufReader::new(File::open(path)?)) else {
        return Ok(Damaged("the archive is cut short or corrupt".into()));
    };
    for n in 0..z.len() {
        match z.by_index(n) {
            Ok(mut f) => {
                let name = f.name().to_string();
                if io::copy(&mut f, &mut io::sink()).is_err() {
                    return Ok(Damaged(format!("`{name}` inside the archive is corrupt")));
                }
            }
            // Encrypted, or a compression method we do not read.
            Err(zip::result::ZipError::UnsupportedArchive(_)) => return Ok(Unknown),
            Err(_) => return Ok(Damaged("the archive is corrupt".into())),
        }
    }
    Ok(Intact)
}

fn ends_with(path: &Path, size: u64, marker: &[u8], within: u64, broken: &str) -> io::Result<Verdict> {
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(size.saturating_sub(within)))?;
    let mut tail = Vec::new();
    f.read_to_end(&mut tail)?;
    Ok(if tail.windows(marker.len()).any(|w| w == marker) { Intact } else { Damaged(broken.into()) })
}

/// Git writes many small files and is the most common casualty.
fn git_file(path: &Path, size: u64) -> io::Result<Option<Verdict>> {
    let parts: Vec<&str> = path.iter().filter_map(|p| p.to_str()).collect();
    let Some(at) = parts.iter().rposition(|p| *p == ".git" || p.ends_with(".git")) else { return Ok(None) };
    let is_hex = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit());
    match &parts[at + 1..] {
        ["objects", dir, rest] if dir.len() == 2 && is_hex(dir) && is_hex(rest) => {
            if size == 0 {
                return Ok(Some(Damaged("empty git object".into())));
            }
            let mut data = Vec::new();
            let read = ZlibDecoder::new(File::open(path)?).take(DB_LIMIT).read_to_end(&mut data);
            let id = format!("{dir}{rest}");
            let actual = if id.len() == 64 { hex(&Sha256::digest(&data)) } else { hex(&Sha1::digest(&data)) };
            Ok(Some(if read.is_ok() && actual == id { Intact } else { Damaged("corrupt git object".into()) }))
        }
        ["objects", "pack", f] if f.ends_with(".pack") || f.ends_with(".idx") => Ok(Some(trailer(path, size)?)),
        ["index"] => Ok(Some(trailer(path, size)?)),
        ["HEAD"] | ["refs", "heads" | "tags" | "remotes", ..] => {
            let text = fs::read(path)?;
            let text = String::from_utf8_lossy(&text);
            let t = text.trim();
            let good = t.starts_with("ref: ") || (matches!(t.len(), 40 | 64) && is_hex(t));
            Ok(Some(if good { Intact } else { Damaged("git branch pointer is empty or garbage".into()) }))
        }
        _ => Ok(None),
    }
}

/// Packs and the index end with a hash of everything before it.
fn trailer(path: &Path, size: u64) -> io::Result<Verdict> {
    let broken = || Damaged("git data does not match its checksum".into());
    if size < 32 {
        return Ok(broken());
    }
    if size > DB_LIMIT {
        return Ok(Unknown);
    }
    let data = fs::read(path)?;
    let (body, sum) = data.split_at(data.len() - 20);
    // index.skipHash leaves zeros here on purpose.
    if sum.iter().all(|b| *b == 0) && body.starts_with(b"DIRC") && body.iter().rev().take(64).any(|b| *b != 0) {
        return Ok(Unknown);
    }
    if Sha1::digest(body)[..] == *sum {
        return Ok(Intact);
    }
    let (body, sum) = data.split_at(data.len() - 32);
    Ok(if Sha256::digest(body)[..] == *sum { Intact } else { broken() })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

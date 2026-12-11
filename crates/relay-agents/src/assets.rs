//! The phone page's files, served by [`crate::http::serve`] from an exact list made when the page
//! is built.
//!
//! The build (`scripts/phone-assets.ts`, a Vite plugin) writes [`LIST_FILE`] next to the built
//! page: the phone entry and every file it loads (its scripts, styles, fonts, icons and web
//! manifest), and for each file whether its name carries a content hash. [`ListedAssets`] reads
//! that list and the files it names once, when it is made, and answers only those: the entry at
//! `/` (and `/pair`) and each listed file at `/assets/<name>`. Nothing else of the built page is
//! reachable, not another entry, not a file the list does not name, not a source map.

use std::collections::HashMap;
use std::fmt;
use std::io::Read;
use std::path::Path;

pub use hyper::body::Bytes;
use serde::Deserialize;

/// The list of the phone's files the build writes into the built page's folder.
pub const LIST_FILE: &str = "phone-assets.json";
/// The version of the list's format this server reads.
pub const LIST_VERSION: u32 = 1;
/// The largest file the list may name.
pub const MAX_ASSET_BYTES: u64 = 16 * 1024 * 1024;
/// The longest file name the list may name.
const MAX_NAME: usize = 160;

/// The phone page's files, as [`crate::http::serve`] answers them.
pub trait Assets: Send + Sync {
    /// The file answered at `path` and its content type: `/` is the phone's entry page (also
    /// answered at `/pair`), `/assets/<name>` one of its files. `None`: not a file of the page.
    fn get(&self, path: &str) -> Option<(Bytes, &'static str)>;

    /// Whether the file at `path` has a content hash in its name, so it may be kept for a long
    /// time. Without one it is fetched again every time.
    fn immutable(&self, _path: &str) -> bool {
        false
    }
}

/// No page at all: every page file is 404 (a server that runs before the phone page is built).
pub struct NoAssets;

impl Assets for NoAssets {
    fn get(&self, _path: &str) -> Option<(Bytes, &'static str)> {
        None
    }
}

/// The content type of a file the page may load, by its extension; any other kind of file is not
/// served.
pub fn content_type(name: &str) -> Option<&'static str> {
    let (_, extension) = name.rsplit_once('.')?;
    Some(match extension {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "webmanifest" => "application/manifest+json",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        _ => return None,
    })
}

/// A file name the page may use: ASCII letters, digits, `.`, `-` and `_`, not starting with a dot,
/// no `..`, no folder, not a source map.
pub fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && !name.starts_with('.')
        && !name.contains("..")
        && !name.ends_with(".map")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// The path a request for a page file is looked up under: `/` for `/` and `/pair` (the entry),
/// `/assets/<name>` for a plain name directly in `/assets/`. Anything else is no page file.
pub fn page_path(path: &str) -> Option<&str> {
    match path {
        "/" | "/pair" => Some("/"),
        _ => path
            .strip_prefix("/assets/")
            .is_some_and(plain_name)
            .then_some(path),
    }
}

/// Why a list of the phone's files was refused. The server then answers no page file at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListError {
    /// The list is not there, or not the list this server reads.
    BadList(String),
    /// A name in the list is not one the server may answer.
    BadName(String),
    /// A listed file is missing, unreadable, too large or of a kind not served.
    BadFile(String),
}

impl fmt::Display for ListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ListError::BadList(why) => {
                write!(f, "The phone page's list of files is unusable: {why}")
            }
            ListError::BadName(name) => {
                write!(
                    f,
                    "The phone page's list names a file that is not served: {name}"
                )
            }
            ListError::BadFile(name) => {
                write!(f, "A file of the phone page cannot be served: {name}")
            }
        }
    }
}

impl std::error::Error for ListError {}

/// The list as the build writes it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    version: u32,
    /// The entry page's name in the built page's folder (`remote.html`).
    entry: String,
    files: Vec<ListedFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListedFile {
    /// `assets/<name>` in the built page's folder.
    path: String,
    /// The name carries a content hash.
    hashed: bool,
}

struct File {
    bytes: Bytes,
    content_type: &'static str,
    immutable: bool,
}

/// The phone's files from the list the build wrote, read once when made: exactly those, nothing
/// else.
pub struct ListedAssets {
    files: HashMap<String, File>,
}

impl ListedAssets {
    /// Reads the list `list` and every file it names through `read` (given the file's path in the
    /// built page's folder: the entry's name, or `assets/<name>`). Any name, file or kind of file
    /// the server would not answer refuses the whole list.
    pub fn from_list(
        list: &[u8],
        read: impl Fn(&str) -> Option<Vec<u8>>,
    ) -> Result<ListedAssets, ListError> {
        let list: List =
            serde_json::from_slice(list).map_err(|err| ListError::BadList(err.to_string()))?;
        if list.version != LIST_VERSION {
            return Err(ListError::BadList(format!(
                "version {} is not {LIST_VERSION}",
                list.version
            )));
        }
        if !plain_name(&list.entry) || !list.entry.ends_with(".html") {
            return Err(ListError::BadName(list.entry));
        }
        let mut files = HashMap::with_capacity(list.files.len() + 1);
        let entry = Self::file(&list.entry, false, &read)?;
        files.insert("/".to_owned(), entry);
        for listed in list.files {
            let Some(name) = listed
                .path
                .strip_prefix("assets/")
                .filter(|n| plain_name(n))
            else {
                return Err(ListError::BadName(listed.path));
            };
            // The entry is answered at `/` only; never also as an asset.
            if name.ends_with(".html") {
                return Err(ListError::BadName(listed.path));
            }
            let file = Self::file(&listed.path, listed.hashed, &read)?;
            if files.insert(format!("/{}", listed.path), file).is_some() {
                return Err(ListError::BadList(format!(
                    "{} is listed twice",
                    listed.path
                )));
            }
        }
        Ok(ListedAssets { files })
    }

    fn file(
        path: &str,
        hashed: bool,
        read: &impl Fn(&str) -> Option<Vec<u8>>,
    ) -> Result<File, ListError> {
        let content_type = content_type(path).ok_or_else(|| ListError::BadFile(path.to_owned()))?;
        let bytes = read(path)
            .filter(|bytes| bytes.len() as u64 <= MAX_ASSET_BYTES)
            .ok_or_else(|| ListError::BadFile(path.to_owned()))?;
        Ok(File {
            bytes: Bytes::from(bytes),
            content_type,
            immutable: hashed,
        })
    }

    /// Reads [`LIST_FILE`] in the built page's folder `dir` and the files it names there. A
    /// listed file must be a plain file (not a link) of at most [`MAX_ASSET_BYTES`].
    pub fn from_dir(dir: &Path) -> Result<ListedAssets, ListError> {
        let list = read_plain_file(&dir.join(LIST_FILE))
            .ok_or_else(|| ListError::BadList(format!("{LIST_FILE} cannot be read")))?;
        Self::from_list(&list, |path| read_plain_file(&dir.join(path)))
    }

    /// How many files it answers, the entry included.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

/// A regular file's bytes, at most [`MAX_ASSET_BYTES`]; a link, a folder or a larger file is none.
fn read_plain_file(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_ASSET_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    std::fs::File::open(path)
        .ok()?
        .take(MAX_ASSET_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_ASSET_BYTES).then_some(bytes)
}

impl Assets for ListedAssets {
    fn get(&self, path: &str) -> Option<(Bytes, &'static str)> {
        self.files
            .get(path)
            .map(|file| (file.bytes.clone(), file.content_type))
    }

    fn immutable(&self, path: &str) -> bool {
        self.files.get(path).is_some_and(|file| file.immutable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &str, present: &[(&str, &str)]) -> Result<ListedAssets, ListError> {
        let present: HashMap<String, Vec<u8>> = present
            .iter()
            .map(|(name, text)| ((*name).to_owned(), text.as_bytes().to_vec()))
            .collect();
        ListedAssets::from_list(list.as_bytes(), |path| present.get(path).cloned())
    }

    #[test]
    fn page_paths_are_the_entry_and_plain_names_in_assets_only() {
        assert_eq!(page_path("/"), Some("/"));
        assert_eq!(page_path("/pair"), Some("/"));
        assert_eq!(
            page_path("/assets/app-3f2a9c1d.js"),
            Some("/assets/app-3f2a9c1d.js")
        );
        for refused in [
            "",
            "/index.html",
            "/panel.html",
            "/remote.html",
            "/pair/",
            "/assets",
            "/assets/",
            "/assets/.env",
            "/assets/..",
            "/assets/../devices.json",
            "/assets/a..b.js",
            "/assets/a/b.js",
            "/assets//etc/passwd",
            "/assets/a%2Fb.js",
            "/assets/a%2fb.js",
            "/assets/a\\b.js",
            "/assets/app.js.map",
            "/assets/app-3f2a9c1d.css.map",
            "//assets/app.js",
            "/api/v2/state",
        ] {
            assert_eq!(page_path(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_list_answers_its_entry_and_files_and_nothing_else() {
        let assets = files(
            r#"{"version":1,"entry":"remote.html","files":[
                {"path":"assets/remote-AbCd1234.js","hashed":true},
                {"path":"assets/icon.png","hashed":false}
            ]}"#,
            &[
                ("remote.html", "<html></html>"),
                ("assets/remote-AbCd1234.js", "console.log(1)"),
                ("assets/icon.png", "png"),
                ("assets/panel-XyZw9876.js", "desktop"),
                ("index.html", "desktop"),
            ],
        )
        .unwrap();
        assert_eq!(assets.len(), 3);
        let (entry, kind) = assets.get("/").unwrap();
        assert_eq!(&entry[..], b"<html></html>");
        assert_eq!(kind, "text/html; charset=utf-8");
        assert!(!assets.immutable("/"));
        let (_, kind) = assets.get("/assets/remote-AbCd1234.js").unwrap();
        assert_eq!(kind, "text/javascript; charset=utf-8");
        assert!(assets.immutable("/assets/remote-AbCd1234.js"));
        assert!(!assets.immutable("/assets/icon.png"));
        for absent in [
            "/remote.html",
            "/assets/remote.html",
            "/index.html",
            "/assets/panel-XyZw9876.js",
            "/assets/remote-AbCd1234.js.map",
        ] {
            assert!(assets.get(absent).is_none(), "{absent}");
            assert!(!assets.immutable(absent), "{absent}");
        }
    }

    #[test]
    fn a_list_with_any_name_or_file_the_server_would_not_answer_is_refused_whole() {
        let entry = [("remote.html", "<html></html>")];
        let refused = [
            // Not the list this server reads.
            r#"{"version":2,"entry":"remote.html","files":[]}"#,
            r#"{"version":1,"entry":"remote.html","files":[],"extra":1}"#,
            r#"{"version":1,"entry":"remote.html"}"#,
            "not json",
            // An entry that is not a plain HTML name at the top.
            r#"{"version":1,"entry":"../remote.html","files":[]}"#,
            r#"{"version":1,"entry":"assets/remote.html","files":[]}"#,
            r#"{"version":1,"entry":"remote.js","files":[]}"#,
            // A file outside `assets/`, in a folder, a source map, another page, a kind not served.
            r#"{"version":1,"entry":"remote.html","files":[{"path":"devices.json","hashed":false}]}"#,
            r#"{"version":1,"entry":"remote.html","files":[{"path":"assets/a/b.js","hashed":true}]}"#,
            r#"{"version":1,"entry":"remote.html","files":[{"path":"assets/../x.js","hashed":true}]}"#,
            r#"{"version":1,"entry":"remote.html","files":[{"path":"/assets/x.js","hashed":true}]}"#,
            r#"{"version":1,"entry":"remote.html","files":[{"path":"assets/x.js.map","hashed":true}]}"#,
            r#"{"version":1,"entry":"remote.html","files":[{"path":"assets/panel.html","hashed":false}]}"#,
            r#"{"version":1,"entry":"remote.html","files":[{"path":"assets/x.wasm","hashed":true}]}"#,
            // A file the build lists but that is not there.
            r#"{"version":1,"entry":"remote.html","files":[{"path":"assets/gone-AbCd1234.js","hashed":true}]}"#,
            // The same file twice.
            r#"{"version":1,"entry":"remote.html","files":[{"path":"assets/a.css","hashed":false},{"path":"assets/a.css","hashed":false}]}"#,
        ];
        for list in refused {
            let mut present = entry.to_vec();
            present.push(("assets/a.css", "a{}"));
            present.push(("assets/x.wasm", "wasm"));
            present.push(("assets/x.js.map", "{}"));
            assert!(files(list, &present).is_err(), "{list}");
        }
        // The entry itself must be there.
        assert!(files(r#"{"version":1,"entry":"remote.html","files":[]}"#, &[]).is_err());
    }

    #[test]
    fn only_known_kinds_of_files_have_a_content_type() {
        assert_eq!(content_type("a.woff2"), Some("font/woff2"));
        assert_eq!(content_type("a.svg"), Some("image/svg+xml"));
        assert_eq!(
            content_type("manifest.webmanifest"),
            Some("application/manifest+json")
        );
        for unknown in ["a", "a.map", "a.json", "a.wasm", "a.txt", "a.JS", "a.exe"] {
            assert_eq!(content_type(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn a_folder_is_read_through_its_list_and_a_link_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("remote.html", "<html></html>");
        write("assets/remote-AbCd1234.js", "js");
        write("index.html", "desktop");
        write(
            LIST_FILE,
            r#"{"version":1,"entry":"remote.html","files":[{"path":"assets/remote-AbCd1234.js","hashed":true}]}"#,
        );
        let assets = ListedAssets::from_dir(dir.path()).unwrap();
        assert_eq!(assets.len(), 2);
        assert!(assets.get("/index.html").is_none());

        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::fs::write(outside.path().join("secret.js"), "secret").unwrap();
            std::fs::remove_file(dir.path().join("assets/remote-AbCd1234.js")).unwrap();
            std::os::unix::fs::symlink(
                outside.path().join("secret.js"),
                dir.path().join("assets/remote-AbCd1234.js"),
            )
            .unwrap();
            assert!(ListedAssets::from_dir(dir.path()).is_err());
        }

        let empty = tempfile::tempdir().unwrap();
        assert!(ListedAssets::from_dir(empty.path()).is_err());
    }
}

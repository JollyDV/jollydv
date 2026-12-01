//! The static web bundle: read once at startup from `--web-dir` into memory.
//!
//! The walk never follows a symlink, takes regular files only and goes at most [`MAX_DEPTH`] directories deep.
//! The directory, every directory under it and every file must be owned by the expected uid (0 in production) and
//! not writable by group or others (on Windows: pass the trusted-files rule `Readable`), or the
//! load fails naming the path. Only a fixed set of extensions is kept,
//! each with a fixed `Content-Type`; anything else is skipped with a log line.

use std::collections::BTreeMap;
use std::fmt;
#[cfg(unix)]
use std::fs::File;
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};

use http::StatusCode as S;
use http::header::{ALLOW, CONTENT_LENGTH, CONTENT_TYPE};
use http::{HeaderValue, Method, Response};

use crate::login::{Resp, error};

/// Directories below `--web-dir` the walk goes into.
const MAX_DEPTH: usize = 4;
/// Files a bundle may hold.
const MAX_FILES: usize = 256;
/// Bytes a bundle may hold in total.
const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Where the operator puts the sign-in logo.
pub const BRAND_LOGO: &str = "/etc/jdv/branding/logo.png";
/// The request name of the sign-in logo.
const BRAND_NAME: &str = "/branding/logo";
/// The bundle's own logo, served when the operator's is absent or refused.
const BRAND_DEFAULT: &str = "/branding/logo.svg";
/// Bytes the operator's logo may hold.
const BRAND_MAX_BYTES: u64 = 262_144;
/// Pixels the operator's logo may be wide or high.
const BRAND_MAX_SIDE: u32 = 2048;
/// The PNG signature, then the first chunk's length (13) and type, which must be `IHDR`.
const PNG_HEAD: &[u8; 16] = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR";

/// One file of the bundle, in memory.
#[derive(Debug)]
pub struct Asset {
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

/// The loaded bundle: request names (`/index.html`, `/assets/app.js`) to their files.
#[derive(Debug, Default)]
pub struct Bundle {
    files: BTreeMap<String, Asset>,
}

/// Why a load failed, naming the path at fault.
#[derive(Debug)]
pub struct LoadError {
    pub path: PathBuf,
    pub reason: String,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "web bundle: {}: {}", self.path.display(), self.reason)
    }
}

impl std::error::Error for LoadError {}

fn err(path: &Path, reason: impl Into<String>) -> LoadError {
    LoadError {
        path: path.to_path_buf(),
        reason: reason.into(),
    }
}

/// The fixed `Content-Type` of a kept extension, `None` for one that is skipped.
fn content_type(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1;
    Some(match ext {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        _ => return None,
    })
}

/// `md`'s owner uid and mode.
#[cfg(unix)]
fn owner_mode(md: &Metadata) -> (u32, u32) {
    use std::os::unix::fs::MetadataExt;
    (md.uid(), md.mode())
}

/// `md`'s device and inode.
#[cfg(unix)]
fn identity(md: &Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (md.dev(), md.ino())
}

/// Owned by `uid` and not writable by group or others.
#[cfg(unix)]
pub(crate) fn check_owner(path: &Path, md: &Metadata, uid: u32) -> Result<(), LoadError> {
    let (owner, mode) = owner_mode(md);
    if owner != uid {
        return Err(err(path, format!("owned by uid {owner}, expected {uid}")));
    }
    if mode & 0o022 != 0 {
        return Err(err(path, "writable by group or others"));
    }
    Ok(())
}

/// Passes the trusted-files rule `Readable` on one handle's facts; a uid means nothing there.
#[cfg(windows)]
pub(crate) fn check_owner(path: &Path, md: &Metadata, _uid: u32) -> Result<(), LoadError> {
    crate::win_files::check(&jdv_platform_win::trusted::Win32, path, md.is_dir())
}

impl Bundle {
    /// Reads the bundle under `dir`, every directory and file owned by `expected_uid`.
    pub fn load(dir: &Path, expected_uid: u32) -> Result<Bundle, LoadError> {
        let md = fs::symlink_metadata(dir).map_err(|e| err(dir, e.to_string()))?;
        if !md.is_dir() {
            return Err(err(dir, "not a directory"));
        }
        check_owner(dir, &md, expected_uid)?;
        let mut b = Bundle {
            files: BTreeMap::new(),
        };
        let mut total = 0u64;
        b.walk(dir, "", 0, expected_uid, &mut total)?;
        Ok(b)
    }

    fn walk(
        &mut self,
        dir: &Path,
        prefix: &str,
        depth: usize,
        uid: u32,
        total: &mut u64,
    ) -> Result<(), LoadError> {
        let entries = fs::read_dir(dir).map_err(|e| err(dir, e.to_string()))?;
        for entry in entries {
            let entry = entry.map_err(|e| err(dir, e.to_string()))?;
            let path = entry.path();
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                log::warn!("web bundle: skipping {}: name is not UTF-8", path.display());
                continue;
            };
            let md = fs::symlink_metadata(&path).map_err(|e| err(&path, e.to_string()))?;
            let request = format!("{prefix}/{name}");
            if md.is_dir() {
                check_owner(&path, &md, uid)?;
                if depth >= MAX_DEPTH {
                    log::warn!(
                        "web bundle: skipping {}: deeper than {MAX_DEPTH} directories",
                        path.display()
                    );
                    continue;
                }
                self.walk(&path, &request, depth + 1, uid, total)?;
            } else if md.is_file() {
                check_owner(&path, &md, uid)?;
                let Some(content_type) = content_type(&name) else {
                    log::warn!(
                        "web bundle: skipping {}: extension not served",
                        path.display()
                    );
                    continue;
                };
                if self.files.len() >= MAX_FILES {
                    return Err(err(&path, format!("more than {MAX_FILES} files")));
                }
                *total += md.len();
                if *total > MAX_BYTES {
                    return Err(err(&path, format!("more than {MAX_BYTES} bytes in total")));
                }
                let body = read_same(&path, &md)?;
                self.files.insert(request, Asset { content_type, body });
            } else {
                log::warn!(
                    "web bundle: skipping {}: not a regular file or directory",
                    path.display()
                );
            }
        }
        Ok(())
    }

    /// Adds `/branding/logo`, once at startup: the operator's PNG at `logo` when it passes its checks, else a
    /// copy of the bundle's `/branding/logo.svg` (none: the name stays unknown, 404). A missing file is silent;
    /// a refused one is logged and never fails the start.
    pub fn brand(&mut self, logo: &Path, uid: u32) {
        let operator = match operator_logo(logo, uid) {
            Ok(png) => png,
            Err(e) => {
                log::warn!(
                    "sign-in logo: {}: {}; serving the default",
                    e.path.display(),
                    e.reason
                );
                None
            }
        };
        let asset = match operator {
            Some(body) => Asset {
                content_type: "image/png",
                body,
            },
            None => match self.files.get(BRAND_DEFAULT) {
                Some(a) => Asset {
                    content_type: a.content_type,
                    body: a.body.clone(),
                },
                None => return,
            },
        };
        self.files.insert(BRAND_NAME.to_owned(), asset);
    }

    /// Answers a request for `target` (a path, maybe with a query) from memory. The path is matched exactly
    /// against the loaded names, never decoded or normalised, so `..`, `%2e`, `//` and `\` get 404. `GET` and
    /// `HEAD` (without a body) only; any other method gets 405 with `Allow: GET, HEAD`.
    pub fn get(&self, method: &Method, target: &str) -> Resp {
        if method != Method::GET && method != Method::HEAD {
            let mut r = error(S::METHOD_NOT_ALLOWED, "bad_method");
            r.headers_mut()
                .insert(ALLOW, HeaderValue::from_static("GET, HEAD"));
            return r;
        }
        let path = target.split_once('?').map_or(target, |(p, _)| p);
        let name = if path == "/" { "/index.html" } else { path };
        let Some(asset) = self.files.get(name) else {
            return error(S::NOT_FOUND, "not_found");
        };
        let body = if method == Method::HEAD {
            Vec::new()
        } else {
            asset.body.clone()
        };
        let mut r = Response::new(body);
        let h = r.headers_mut();
        h.insert(CONTENT_TYPE, HeaderValue::from_static(asset.content_type));
        // The file's length for HEAD too, as the GET would send it (RFC 9110 §8.6).
        h.insert(CONTENT_LENGTH, asset.body.len().into());
        r
    }
}

/// The operator's logo at `path`: `Ok(None)` when there is none, an error naming why it is refused.
fn operator_logo(path: &Path, uid: u32) -> Result<Option<Vec<u8>>, LoadError> {
    let md = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        r => r.map_err(|e| err(path, e.to_string()))?,
    };
    if !md.is_file() {
        return Err(err(path, "not a regular file"));
    }
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let dmd = fs::symlink_metadata(dir).map_err(|e| err(dir, e.to_string()))?;
    if !dmd.is_dir() {
        return Err(err(dir, "not a directory"));
    }
    check_owner(dir, &dmd, uid)?;
    check_owner(path, &md, uid)?;
    if md.len() > BRAND_MAX_BYTES {
        return Err(err(path, format!("more than {BRAND_MAX_BYTES} bytes")));
    }
    let body = read_same(path, &md)?;
    if body.len() < 24 || !body.starts_with(PNG_HEAD) {
        return Err(err(path, "not a PNG"));
    }
    let side = |at: usize| u32::from_be_bytes([body[at], body[at + 1], body[at + 2], body[at + 3]]);
    let (w, h) = (side(16), side(20));
    if !(1..=BRAND_MAX_SIDE).contains(&w) || !(1..=BRAND_MAX_SIDE).contains(&h) {
        return Err(err(
            path,
            format!("{w}x{h} pixels, each side must be 1 to {BRAND_MAX_SIDE}"),
        ));
    }
    Ok(Some(body))
}

/// Reads the file `md` described, refusing it if what opens is another file (swapped since the check).
#[cfg(unix)]
pub(crate) fn read_same(path: &Path, md: &Metadata) -> Result<Vec<u8>, LoadError> {
    use std::io::Read;
    let want = identity(md);
    let mut f = File::open(path).map_err(|e| err(path, e.to_string()))?;
    let opened = f.metadata().map_err(|e| err(path, e.to_string()))?;
    if identity(&opened) != want {
        return Err(err(path, "changed while loading"));
    }
    let mut body = Vec::with_capacity(md.len() as usize);
    (&mut f)
        .take(md.len())
        .read_to_end(&mut body)
        .map_err(|e| err(path, e.to_string()))?;
    if body.len() as u64 != md.len() {
        return Err(err(path, "changed while loading"));
    }
    Ok(body)
}

/// The `md.len()` bytes of the file at `path`, from the one handle whose facts pass `Readable`.
#[cfg(windows)]
pub(crate) fn read_same(path: &Path, md: &Metadata) -> Result<Vec<u8>, LoadError> {
    crate::win_files::read(&jdv_platform_win::trusted::Win32, path, md.len())
}

// The tests set Unix owners and modes; win_files tests the Windows check with its fake.
#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn me() -> u32 {
        rustix::process::getuid().as_raw()
    }

    /// An empty bundle directory, mode 0755, for test `name`.
    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("jdvd-bundle-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        mkdir(&d);
        d
    }

    fn mkdir(p: &Path) {
        fs::create_dir_all(p).unwrap();
        fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn put(p: &Path, body: &[u8]) {
        fs::write(p, body).unwrap();
        fs::set_permissions(p, fs::Permissions::from_mode(0o644)).unwrap();
    }

    fn names(b: &Bundle) -> Vec<&str> {
        b.files.keys().map(String::as_str).collect()
    }

    #[test]
    fn loads_each_content_type_and_skips_other_extensions() {
        let d = tmp("types");
        mkdir(&d.join("assets"));
        let want = [
            ("/index.html", "text/html; charset=utf-8"),
            ("/assets/app.js", "text/javascript; charset=utf-8"),
            ("/assets/app.css", "text/css; charset=utf-8"),
            ("/assets/logo.svg", "image/svg+xml"),
            ("/assets/logo.png", "image/png"),
            ("/favicon.ico", "image/x-icon"),
            ("/manifest.json", "application/json; charset=utf-8"),
            ("/robots.txt", "text/plain; charset=utf-8"),
        ];
        for (n, _) in want {
            put(&d.join(&n[1..]), n.as_bytes());
        }
        put(&d.join("README.md"), b"skip");
        put(&d.join("assets/app.js.map"), b"skip");
        put(&d.join("noext"), b"skip");
        let b = Bundle::load(&d, me()).unwrap();
        assert_eq!(b.files.len(), want.len(), "{:?}", names(&b));
        for (n, ct) in want {
            let a = &b.files[n];
            assert_eq!(a.content_type, ct, "{n}");
            assert_eq!(a.body, n.as_bytes(), "{n}");
        }
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn symlinked_file_and_directory_are_skipped() {
        let d = tmp("symlink");
        let outside = tmp("symlink-outside");
        put(&outside.join("secret.txt"), b"secret");
        put(&d.join("index.html"), b"hi");
        symlink(outside.join("secret.txt"), d.join("link.txt")).unwrap();
        symlink(&outside, d.join("linkdir")).unwrap();
        let b = Bundle::load(&d, me()).unwrap();
        assert_eq!(names(&b), ["/index.html"]);
        fs::remove_dir_all(&d).unwrap();
        fs::remove_dir_all(&outside).unwrap();
    }

    #[test]
    fn deeper_than_four_directories_is_skipped() {
        let d = tmp("depth");
        let four = d.join("a/b/c/d");
        mkdir(&d.join("a"));
        mkdir(&d.join("a/b"));
        mkdir(&d.join("a/b/c"));
        mkdir(&four);
        mkdir(&four.join("e"));
        put(&four.join("ok.js"), b"1");
        put(&four.join("e/deep.js"), b"2");
        let b = Bundle::load(&d, me()).unwrap();
        assert_eq!(names(&b), ["/a/b/c/d/ok.js"]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn group_writable_file_refuses_naming_it() {
        let d = tmp("gw");
        mkdir(&d.join("assets"));
        put(&d.join("index.html"), b"hi");
        let f = d.join("assets/app.js");
        put(&f, b"x");
        fs::set_permissions(&f, fs::Permissions::from_mode(0o664)).unwrap();
        let e = Bundle::load(&d, me()).unwrap_err();
        assert_eq!(e.path, f);
        assert!(e.to_string().contains("assets/app.js"), "{e}");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn other_uid_refuses_naming_the_top_directory() {
        let d = tmp("uid");
        put(&d.join("index.html"), b"hi");
        let e = Bundle::load(&d, me().wrapping_add(1)).unwrap_err();
        assert_eq!(e.path, d);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn at_most_256_files() {
        let d = tmp("count");
        for i in 0..MAX_FILES {
            put(&d.join(format!("{i}.js")), b"x");
        }
        assert_eq!(Bundle::load(&d, me()).unwrap().files.len(), MAX_FILES);
        put(&d.join("one-more.js"), b"x");
        let e = Bundle::load(&d, me()).unwrap_err();
        assert!(e.reason.contains("256 files"), "{e}");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn at_most_16_mib_in_total() {
        let d = tmp("bytes");
        let half = (MAX_BYTES / 2) as usize;
        put(&d.join("a.png"), &vec![0; half]);
        put(&d.join("b.png"), &vec![0; half]);
        let b = Bundle::load(&d, me()).unwrap();
        assert_eq!(
            b.files.values().map(|a| a.body.len()).sum::<usize>(),
            MAX_BYTES as usize
        );
        put(&d.join("b.png"), &vec![0; half + 1]);
        let e = Bundle::load(&d, me()).unwrap_err();
        assert!(e.reason.contains("bytes in total"), "{e}");
        fs::remove_dir_all(&d).unwrap();
    }

    /// A bundle with the app page, one asset and one skipped file.
    fn served(name: &str) -> (PathBuf, Bundle) {
        let d = tmp(name);
        mkdir(&d.join("assets"));
        put(&d.join("index.html"), b"<app>");
        put(&d.join("assets/app.js"), b"js");
        put(&d.join("assets/app.js.map"), b"skip");
        let b = Bundle::load(&d, me()).unwrap();
        (d, b)
    }

    #[test]
    fn get_matches_exactly_and_ignores_the_query() {
        let (d, b) = served("get");
        for target in ["/", "/index.html", "/?codec=vp9", "/index.html?x=1"] {
            let r = b.get(&Method::GET, target);
            assert_eq!(r.status(), S::OK, "{target}");
            assert_eq!(r.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
            assert_eq!(r.body(), b"<app>", "{target}");
        }
        let r = b.get(&Method::GET, "/assets/app.js");
        assert_eq!(r.status(), S::OK);
        assert_eq!(r.headers()[CONTENT_TYPE], "text/javascript; charset=utf-8");
        assert_eq!(r.body(), b"js");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn get_never_decodes_or_normalises() {
        let (d, b) = served("traversal");
        for target in [
            "/../x",
            "/%2e%2e/x",
            "//etc/passwd",
            "/assets/../index.html",
            "/assets/%2F..",
            "/assets/app.js.map",
            "/%69ndex.html",
            "/assets\\app.js",
            "/assets//app.js",
            "/assets/",
            "",
        ] {
            let r = b.get(&Method::GET, target);
            assert_eq!(r.status(), S::NOT_FOUND, "{target}");
            assert_ne!(r.body(), b"<app>", "{target}");
        }
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn head_has_no_body_and_other_methods_get_405() {
        let (d, b) = served("methods");
        let r = b.get(&Method::HEAD, "/");
        assert_eq!(r.status(), S::OK);
        assert_eq!(r.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
        assert!(r.body().is_empty());
        assert_eq!(b.get(&Method::HEAD, "/nope").status(), S::NOT_FOUND);
        for m in [Method::POST, Method::PUT, Method::DELETE, Method::OPTIONS] {
            let r = b.get(&m, "/");
            assert_eq!(r.status(), S::METHOD_NOT_ALLOWED, "{m}");
            assert_eq!(r.headers()[ALLOW], "GET, HEAD", "{m}");
        }
        fs::remove_dir_all(&d).unwrap();
    }

    const SVG: &[u8] = b"<svg/>";

    /// A PNG head with an `IHDR` of `w` by `h`, padded to a whole (if not decodable) file.
    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut b = PNG_HEAD.to_vec();
        b.extend(w.to_be_bytes());
        b.extend(h.to_be_bytes());
        b.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
        b
    }

    /// A bundle with (`svg`) or without the default logo, and an empty logo directory, mode 0755, beside it.
    fn branded(name: &str, svg: bool) -> (PathBuf, Bundle, PathBuf) {
        let d = tmp(&format!("brand-{name}"));
        if svg {
            mkdir(&d.join("branding"));
            put(&d.join("branding/logo.svg"), SVG);
        }
        let b = Bundle::load(&d, me()).unwrap();
        let logo_dir = tmp(&format!("brand-{name}-etc"));
        (d, b, logo_dir)
    }

    fn logo(b: &Bundle) -> Resp {
        b.get(&Method::GET, "/branding/logo")
    }

    fn assert_default(b: &Bundle, case: &str) {
        let r = logo(b);
        assert_eq!(r.status(), S::OK, "{case}");
        assert_eq!(r.headers()[CONTENT_TYPE], "image/svg+xml", "{case}");
        assert_eq!(r.body(), SVG, "{case}");
    }

    #[test]
    fn no_operator_logo_serves_the_default() {
        let (d, mut b, e) = branded("default", true);
        b.brand(&e.join("logo.png"), me());
        assert_default(&b, "no file");
        fs::remove_dir_all(&d).unwrap();
        fs::remove_dir_all(&e).unwrap();
    }

    #[test]
    fn a_valid_png_is_served_as_image_png() {
        let (d, mut b, e) = branded("png", true);
        let body = png(2048, 1);
        put(&e.join("logo.png"), &body);
        b.brand(&e.join("logo.png"), me());
        let r = logo(&b);
        assert_eq!(r.status(), S::OK);
        assert_eq!(r.headers()[CONTENT_TYPE], "image/png");
        assert_eq!(r.body(), &body);
        // Read once: a change after the start is never seen.
        put(&e.join("logo.png"), &png(1, 1));
        assert_eq!(logo(&b).body(), &body);
        fs::remove_dir_all(&d).unwrap();
        fs::remove_dir_all(&e).unwrap();
    }

    #[test]
    fn a_refused_logo_serves_the_default() {
        type Spoil = fn(&Path, &Path) -> u32;
        let cases: [(&str, Spoil); 7] = [
            ("symlink", |e, f| {
                put(&e.join("real.png"), &png(1, 1));
                symlink(e.join("real.png"), f).unwrap();
                me()
            }),
            ("wrong uid", |_, f| {
                put(f, &png(1, 1));
                me().wrapping_add(1)
            }),
            ("group-writable file", |_, f| {
                put(f, &png(1, 1));
                fs::set_permissions(f, fs::Permissions::from_mode(0o664)).unwrap();
                me()
            }),
            ("group-writable directory", |e, f| {
                put(f, &png(1, 1));
                fs::set_permissions(e, fs::Permissions::from_mode(0o775)).unwrap();
                me()
            }),
            ("262145 bytes", |_, f| {
                let mut body = png(1, 1);
                body.resize(BRAND_MAX_BYTES as usize + 1, 0);
                put(f, &body);
                me()
            }),
            ("jpeg", |_, f| {
                put(f, b"\xff\xd8\xff\xe0\0\x10JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
                me()
            }),
            ("4096 wide", |_, f| {
                put(f, &png(4096, 1));
                me()
            }),
        ];
        for (i, (case, spoil)) in cases.into_iter().enumerate() {
            let (d, mut b, e) = branded(&format!("refused{i}"), true);
            let f = e.join("logo.png");
            let uid = spoil(&e, &f);
            b.brand(&f, uid);
            assert_default(&b, case);
            fs::remove_dir_all(&d).unwrap();
            fs::remove_dir_all(&e).unwrap();
        }
    }

    #[test]
    fn neither_logo_is_404() {
        let (d, mut b, e) = branded("none", false);
        b.brand(&e.join("logo.png"), me());
        assert_eq!(logo(&b).status(), S::NOT_FOUND);
        fs::remove_dir_all(&d).unwrap();
        fs::remove_dir_all(&e).unwrap();
    }
}

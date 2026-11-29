use crate::winrt::*;
use std::path::PathBuf;
use windows_core::*;

pub fn remove_image_size(url: &str) -> &str {
    let mut position = url.len();
    while let Some(eq) = url[..position].rfind('=') {
        let mut index = eq + 1;
        let bytes = url.as_bytes();
        // Skip whitespace after '='.
        while index < url.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        // Width digits.
        let width_start = index;
        while index < url.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        let has_width = index > width_start;
        let mut matched = has_width && index < url.len() && bytes[index] == b'x';
        if matched {
            index += 1;
            let height_start = index;
            while index < url.len() && bytes[index].is_ascii_digit() {
                index += 1;
            }
            matched = index > height_start;
            if matched {
                // Skip trailing whitespace and trim whitespace before '='.
                while index < url.len() && bytes[index].is_ascii_whitespace() {
                    index += 1;
                }
                if index == url.len() {
                    let mut end = eq;
                    while end > 0 && bytes[end - 1].is_ascii_whitespace() {
                        end -= 1;
                    }
                    return &url[..end];
                }
            }
        }
        if eq == 0 {
            break;
        }
        position = eq;
    }
    url
}

/// Resolves a link URI. The Markdown image size hint (`=WxH`) is not part of a link.
pub fn get_uri(url: &str, base: &str) -> Result<Uri> {
    resolve(url, base)
}

/// Resolves an image URI after dropping the Markdown layout hint (`=WxH`).
pub fn get_image_uri(src: &str, base: &str) -> Result<Uri> {
    resolve(remove_image_size(src), base)
}

fn resolve(url: &str, base: &str) -> Result<Uri> {
    if let Some(file) = absolute_windows_path_uri(url) {
        return Uri::CreateUri(&file);
    }
    if let Ok(uri) = Uri::CreateUri(url) {
        return Ok(uri);
    }

    if !base.is_empty() && !base.chars().all(char::is_whitespace) {
        let base_end = base
            .rfind(|c: char| c != '/')
            .map(|index| index + 1)
            .unwrap_or(0);
        let base = &base[..base_end];
        let url_start = url.find(|c: char| c != '/').unwrap_or(url.len());
        let url = &url[url_start..];
        Uri::CreateUri(&format!("{base}/{url}"))
    } else {
        let url_start = url.find(|c: char| c != '/').unwrap_or(url.len());
        let url = &url[url_start..];
        Uri::CreateUri(&format!("ms-appx:///{url}"))
    }
}

fn absolute_windows_path_uri(url: &str) -> Option<String> {
    let bytes = url.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return Some(format!("file:///{}", url.replace('\\', "/")));
    }
    None
}

pub(crate) fn is_file_uri(uri: &Uri) -> bool {
    uri.SchemeName()
        .map(|scheme| scheme.eq_ignore_ascii_case("file"))
        .unwrap_or(false)
}

/// The local path behind a `file:` URI, with `%XX` escapes decoded.
pub(crate) fn uri_file_path(uri: &Uri) -> Option<PathBuf> {
    if !is_file_uri(uri) {
        return None;
    }
    let path = uri.Path().ok()?;
    let path = percent_decode(&path);
    let path = path.strip_prefix('/').unwrap_or(&path);
    Some(PathBuf::from(
        path.replace('/', std::path::MAIN_SEPARATOR_STR),
    ))
}

pub(crate) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
        {
            decoded.push(high * 16 + low);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// `source` is the raw Markdown destination, which may still carry the `=WxH` hint.
pub fn get_markdown_image_size(source: &str) -> (f64, f64) {
    let without_size = remove_image_size(source);
    if without_size.len() == source.len() {
        return (0.0, 0.0);
    }
    let Some(hint) = source[without_size.len()..].trim().strip_prefix('=') else {
        return (0.0, 0.0);
    };
    let Some((width, height)) = hint.split_once('x') else {
        return (0.0, 0.0);
    };
    (
        width.trim().parse().unwrap_or(0.0),
        height.trim().parse().unwrap_or(0.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::winrt::IUriRuntimeClass;

    fn absolute(uri: Uri) -> String {
        uri.cast::<IUriRuntimeClass>()
            .unwrap()
            .AbsoluteUri()
            .unwrap()
    }

    #[test]
    fn links_keep_a_trailing_size_like_query() {
        assert_eq!(
            absolute(get_uri("https://example.com/?w=10x20", "").unwrap()),
            "https://example.com/?w=10x20"
        );
    }

    #[test]
    fn images_strip_the_layout_hint() {
        assert_eq!(
            absolute(get_image_uri("https://example.com/a.png =100x200", "").unwrap()),
            "https://example.com/a.png"
        );
        assert_eq!(
            get_markdown_image_size("https://example.com/a.png =100x200"),
            (100.0, 200.0)
        );
        assert_eq!(remove_image_size("a.png=100x200"), "a.png");
        assert_eq!(get_markdown_image_size("a.png=100x200"), (100.0, 200.0));
    }

    #[test]
    fn resolves_absolute_windows_paths_and_file_uris() {
        let uri = get_image_uri(r"D:\mcat_opt.gif", "").expect("drive path");
        assert!(is_file_uri(&uri));
        assert_eq!(
            uri_file_path(&uri).expect("path").to_string_lossy(),
            r"D:\mcat_opt.gif"
        );

        let uri = get_image_uri("file:///D:/a%20b.gif", "").expect("file uri");
        assert_eq!(
            uri_file_path(&uri).expect("path").to_string_lossy(),
            r"D:\a b.gif"
        );
    }

    #[test]
    fn a_size_hint_must_reach_the_end_of_the_url() {
        assert_eq!(
            remove_image_size("https://x/?a=1x2&b=3"),
            "https://x/?a=1x2&b=3"
        );
        assert_eq!(get_markdown_image_size("https://x/?a=1x2&b=3"), (0.0, 0.0));
        assert_eq!(get_markdown_image_size("a.png"), (0.0, 0.0));
    }
}

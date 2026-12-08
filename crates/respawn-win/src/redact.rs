//! Hides the user name in report text so a probe file can be shared.

fn is_sep(b: u8) -> bool {
    b == b'\\' || b == b'/'
}

/// Skips one or two separators (two for paths inside JSON strings: `C:\\Users\\name`).
fn skip_seps(b: &[u8], mut i: usize) -> Option<usize> {
    let start = i;
    while i < b.len() && i - start < 2 && is_sep(b[i]) {
        i += 1;
    }
    (i > start).then_some(i)
}

/// Replaces the name in `<drive>:\Users\<name>` with `<user>` everywhere in `text`
/// (either slash, doubled slashes, any case). The rest of the text is untouched.
pub fn user_name(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b':'
            && let Some(j) = skip_seps(bytes, i + 1)
            && bytes.len() >= j + 5
            && bytes[j..j + 5].eq_ignore_ascii_case(b"users")
            && let Some(name_start) = skip_seps(bytes, j + 5)
        {
            let name_end = bytes[name_start..]
                .iter()
                .position(|&c| is_sep(c) || matches!(c, b'"' | b'\'' | b'\n' | b'\r'))
                .map_or(bytes.len(), |p| name_start + p);
            if name_end > name_start {
                out.push_str(&text[copied..name_start]);
                out.push_str("<user>");
                copied = name_end;
                i = name_end;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&text[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_name_only() {
        assert_eq!(
            user_name(r"C:\Users\Bob Smith\AppData\Local\x.exe"),
            r"C:\Users\<user>\AppData\Local\x.exe"
        );
    }

    #[test]
    fn handles_slashes_case_and_many_hits() {
        assert_eq!(
            user_name("a d:/USERS/me/x and C:\\users\\you"),
            "a d:/USERS/<user>/x and C:\\users\\<user>"
        );
    }

    #[test]
    fn json_escaped_paths_and_urls_survive() {
        assert_eq!(
            user_name(r#"{"p":"C:\\Users\\bob\\g","u":"https://a/b"}"#),
            r#"{"p":"C:\\Users\\<user>\\g","u":"https://a/b"}"#
        );
    }

    #[test]
    fn non_ascii_names() {
        assert_eq!(user_name(r"C:\Users\Nguyễn Đức\x"), r"C:\Users\<user>\x");
    }

    #[test]
    fn leaves_other_text_alone() {
        assert_eq!(user_name("no paths here"), "no paths here");
        assert_eq!(
            user_name(r"C:\Program Files\Steam"),
            r"C:\Program Files\Steam"
        );
        assert_eq!(user_name(r"C:\Users\"), r"C:\Users\");
        assert_eq!(user_name("trailing :"), "trailing :");
    }
}

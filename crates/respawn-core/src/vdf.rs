//! Valve KeyValues text format (libraryfolders.vdf, appmanifest_*.acf).

use thiserror::Error;

#[derive(Clone, Debug, PartialEq)]
pub enum Vdf {
    Str(String),
    Map(Vec<(String, Vdf)>),
}

#[derive(Debug, Error, PartialEq)]
pub enum VdfError {
    #[error("unexpected end of input")]
    UnexpectedEof,
    #[error("unterminated string")]
    UnterminatedString,
    #[error("unexpected token at byte {0}")]
    UnexpectedToken(usize),
}

impl Vdf {
    /// First entry whose key matches, ignoring case. `None` on a string value.
    pub fn get(&self, key: &str) -> Option<&Vdf> {
        self.entries()
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Vdf::Str(s) => Some(s),
            Vdf::Map(_) => None,
        }
    }

    pub fn entries(&self) -> &[(String, Vdf)] {
        match self {
            Vdf::Map(m) => m,
            Vdf::Str(_) => &[],
        }
    }

    /// Shortcut: string value of `key`.
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Vdf::as_str)
    }
}

#[derive(Debug, PartialEq)]
enum Tok {
    Str(String),
    Open,
    Close,
}

fn tokenize(text: &str) -> Result<Vec<(usize, Tok)>, VdfError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = Vec::new();
    let mut it = text.char_indices().peekable();
    while let Some(&(pos, c)) = it.peek() {
        match c {
            c if c.is_whitespace() => {
                it.next();
            }
            '{' => {
                it.next();
                out.push((pos, Tok::Open));
            }
            '}' => {
                it.next();
                out.push((pos, Tok::Close));
            }
            '/' if text[pos..].starts_with("//") => {
                while let Some(&(_, c)) = it.peek() {
                    if c == '\n' {
                        break;
                    }
                    it.next();
                }
            }
            '"' => {
                it.next();
                let mut s = String::new();
                let mut closed = false;
                while let Some((_, c)) = it.next() {
                    match c {
                        '"' => {
                            closed = true;
                            break;
                        }
                        '\\' => match it.next() {
                            Some((_, '\\')) => s.push('\\'),
                            Some((_, '"')) => s.push('"'),
                            Some((_, 'n')) => s.push('\n'),
                            Some((_, 't')) => s.push('\t'),
                            // Unknown escape: keep it literally.
                            Some((_, other)) => {
                                s.push('\\');
                                s.push(other);
                            }
                            None => break,
                        },
                        c => s.push(c),
                    }
                }
                if !closed {
                    return Err(VdfError::UnterminatedString);
                }
                out.push((pos, Tok::Str(s)));
            }
            _ => {
                let mut s = String::new();
                while let Some(&(p, c)) = it.peek() {
                    if c.is_whitespace()
                        || matches!(c, '{' | '}' | '"')
                        || text[p..].starts_with("//")
                    {
                        break;
                    }
                    s.push(c);
                    it.next();
                }
                out.push((pos, Tok::Str(s)));
            }
        }
    }
    Ok(out)
}

fn parse_map(
    toks: &[(usize, Tok)],
    i: &mut usize,
    nested: bool,
) -> Result<Vec<(String, Vdf)>, VdfError> {
    let mut entries = Vec::new();
    loop {
        let Some((pos, tok)) = toks.get(*i) else {
            return if nested {
                Err(VdfError::UnexpectedEof)
            } else {
                Ok(entries)
            };
        };
        *i += 1;
        let key = match tok {
            Tok::Str(k) => k.clone(),
            Tok::Close if nested => return Ok(entries),
            _ => return Err(VdfError::UnexpectedToken(*pos)),
        };
        let Some((vpos, vtok)) = toks.get(*i) else {
            return Err(VdfError::UnexpectedEof);
        };
        *i += 1;
        match vtok {
            Tok::Str(v) => entries.push((key, Vdf::Str(v.clone()))),
            Tok::Open => {
                let m = parse_map(toks, i, true)?;
                entries.push((key, Vdf::Map(m)));
            }
            Tok::Close => return Err(VdfError::UnexpectedToken(*vpos)),
        }
    }
}

/// Parses a whole file. The result is a `Map` of the top-level entries, so a manifest is
/// reached as `root.get("AppState")`.
pub fn parse(text: &str) -> Result<Vdf, VdfError> {
    let toks = tokenize(text)?;
    let mut i = 0;
    Ok(Vdf::Map(parse_map(&toks, &mut i, false)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_and_case_insensitive() {
        let v = parse(
            "\"AppState\"\r\n{\r\n\t\"appid\"\t\t\"1245620\"\r\n\t\"Inner\" { \"a\" \"b\" }\r\n}",
        )
        .unwrap();
        let s = v.get("appstate").unwrap();
        assert_eq!(s.get_str("APPID"), Some("1245620"));
        assert_eq!(s.get("inner").unwrap().get_str("a"), Some("b"));
    }

    #[test]
    fn escapes_windows_path() {
        let v = parse(r#""path" "C:\\Program Files (x86)\\Steam" "q" "say \"hi\"\n""#).unwrap();
        assert_eq!(v.get_str("path"), Some(r"C:\Program Files (x86)\Steam"));
        assert_eq!(v.get_str("q"), Some("say \"hi\"\n"));
    }

    #[test]
    fn comments_bom_and_bare_tokens() {
        let v = parse("\u{feff}// header\nroot {\n // c\n key value // tail\n \"k2\" \"v2\"\n}")
            .unwrap();
        let r = v.get("root").unwrap();
        assert_eq!(r.get_str("key"), Some("value"));
        assert_eq!(r.get_str("k2"), Some("v2"));
    }

    #[test]
    fn errors_do_not_panic() {
        assert_eq!(parse("\"a\" {").unwrap_err(), VdfError::UnexpectedEof);
        assert_eq!(parse("\"a").unwrap_err(), VdfError::UnterminatedString);
        assert!(parse("}").is_err());
        assert!(parse("").is_ok());
    }
}

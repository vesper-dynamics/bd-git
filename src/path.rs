//! Repository-relative paths that keep every byte Git reported.
use crate::Error;
use std::{
    ffi::OsStr,
    fmt,
    os::unix::ffi::OsStrExt,
    path::{Component, Path},
};

/// A repository-relative path as Git stores it: bytes, not text.
///
/// [`Display`](fmt::Display) escapes bytes that are not printable UTF-8, so a
/// label is always safe to show and never mistaken for the path itself. Pass
/// the value, not its label, to an operation.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RepoPath(Vec<u8>);

impl RepoPath {
    /// Accept a relative path without `.`, `..` or empty content.
    pub fn new(bytes: impl Into<Vec<u8>>) -> Result<Self, Error> {
        let bytes = bytes.into();
        let path = Path::new(OsStr::from_bytes(&bytes));
        if bytes.is_empty()
            || bytes.contains(&0)
            || !path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(Error::Invalid);
        }
        Ok(Self(bytes))
    }

    /// The exact bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The same bytes as a relative filesystem path.
    pub fn as_path(&self) -> &Path {
        Path::new(self.as_os_str())
    }

    pub(crate) fn as_os_str(&self) -> &OsStr {
        OsStr::from_bytes(&self.0)
    }
}

impl TryFrom<&str> for RepoPath {
    type Error = Error;
    fn try_from(text: &str) -> Result<Self, Error> {
        Self::new(text)
    }
}

impl TryFrom<&Path> for RepoPath {
    type Error = Error;
    fn try_from(path: &Path) -> Result<Self, Error> {
        Self::new(path.as_os_str().as_bytes())
    }
}

impl AsRef<Path> for RepoPath {
    fn as_ref(&self) -> &Path {
        self.as_path()
    }
}

impl PartialEq<str> for RepoPath {
    fn eq(&self, other: &str) -> bool {
        self.0 == other.as_bytes()
    }
}

impl PartialEq<&str> for RepoPath {
    fn eq(&self, other: &&str) -> bool {
        self.0 == other.as_bytes()
    }
}

impl fmt::Display for RepoPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&escape(&self.0))
    }
}

impl fmt::Debug for RepoPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{self}\"")
    }
}

/// Show bytes unambiguously. Controls, direction overrides and invalid UTF-8
/// become escapes; a backslash is doubled only when something was escaped.
pub(crate) fn escape(bytes: &[u8]) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    if let Ok(text) = std::str::from_utf8(bytes)
        && !text.chars().any(hidden)
    {
        return text.to_owned();
    }
    let mut out = String::new();
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            if hidden(c) || c == '\\' {
                out.extend(c.escape_default());
            } else {
                out.push(c);
            }
        }
        for byte in chunk.invalid() {
            out.push_str(&format!("\\x{byte:02x}"));
        }
    }
    out
}

/// Git's quoted form for a patch header, with `prefix` inside the quotes.
pub(crate) fn quote(prefix: &str, path: &RepoPath) -> String {
    let mut out = format!("\"{prefix}");
    for &byte in path.as_bytes() {
        match byte {
            b'"' | b'\\' => {
                out.push('\\');
                out.push(byte.into());
            }
            b' '..=b'~' => out.push(byte.into()),
            _ => out.push_str(&format!("\\{byte:03o}")),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_distinct_and_paths_stay_exact() {
        let odd = RepoPath::new(&b"a\xff\n\\"[..]).unwrap();
        assert_eq!(odd.to_string(), "a\\xff\\n\\\\");
        assert_eq!(odd.as_path().as_os_str().as_bytes(), b"a\xff\n\\");
        assert_eq!(
            RepoPath::try_from("caf\u{e9} \\").unwrap().to_string(),
            "caf\u{e9} \\"
        );
        for bad in ["", "/a", "../a", "a/../b", "a\0"] {
            assert_eq!(RepoPath::try_from(bad), Err(Error::Invalid), "{bad:?}");
        }
    }
}

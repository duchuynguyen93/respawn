//! Case-insensitive path comparison that treats `\` and `/` alike, so Windows-style paths
//! can be tested on any host.

use std::path::Path;

/// Splits on both separators, lowercases, drops empty and `.` components.
pub fn components(path: &str) -> Vec<String> {
    path.split(['/', '\\'])
        .filter(|c| !c.is_empty() && *c != ".")
        .map(str::to_lowercase)
        .collect()
}

pub fn path_components(path: &Path) -> Vec<String> {
    components(&path.to_string_lossy())
}

/// True when `child` lies strictly below `parent` (component-wise, never by string prefix).
pub fn is_within(child: &[String], parent: &[String]) -> bool {
    !parent.is_empty() && child.len() > parent.len() && child[..parent.len()] == *parent
}

/// Lowercase last component of a path, either separator.
pub fn file_name_lower(path: &Path) -> String {
    path_components(path).pop().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_both_separators() {
        assert_eq!(
            components(r"C:\Games/Foo\x.EXE"),
            ["c:", "games", "foo", "x.exe"]
        );
    }

    #[test]
    fn within_is_component_wise() {
        let foo = components(r"C:\Games\Foo");
        assert!(is_within(&components(r"c:/games/foo/bin/x.exe"), &foo));
        assert!(!is_within(&components(r"C:\Games\FooBar\x.exe"), &foo));
        assert!(!is_within(&foo, &foo));
    }
}

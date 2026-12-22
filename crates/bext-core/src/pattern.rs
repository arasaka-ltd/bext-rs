use regex::Regex;

/// Gitignore-style path pattern matcher matching Blender's `PathPatternMatch` 1:1.
///
/// Paths passed to [`Self::test_path`] must:
/// - Use forward slashes (`/`)
/// - Have no leading `/` or `./`
/// - End with `/` when representing a directory
#[derive(Debug, Clone)]
pub struct PathPatternMatch {
    regex_list: Vec<(bool, Regex)>,
}

impl PathPatternMatch {
    /// Compile a sequence of gitignore-style patterns.
    pub fn new<S: AsRef<str>>(patterns: &[S]) -> Result<Self, String> {
        let mut pattern_groups: Vec<(bool, Vec<String>)> = Vec::new();

        for raw in patterns {
            let mut pattern = raw.as_ref();
            let negate = if pattern.starts_with('!') {
                pattern = pattern.trim_start_matches('!');
                true
            } else {
                false
            };

            if pattern.is_empty() {
                continue;
            }

            let single = pattern_match_as_regex_single(pattern);
            match pattern_groups.last_mut() {
                Some((last_negate, list)) if *last_negate == negate => list.push(single),
                _ => pattern_groups.push((negate, vec![single])),
            }
        }

        let mut regex_list = Vec::with_capacity(pattern_groups.len());
        for (negate, pattern_list) in pattern_groups {
            // Python uses `re.compile("(?:...) ", re.MULTILINE).match(path_test)`.
            // Anchor with `\A` and enable multiline `(?m)` for exact equivalence.
            let combined = format!(r"(?m)\A(?:{})", pattern_list.join("|"));
            let compiled = Regex::new(&combined)
                .map_err(|e| format!("failed to compile path pattern regex `{combined}`: {e}"))?;
            regex_list.push((negate, compiled));
        }

        Ok(Self { regex_list })
    }

    /// Test whether a normalized relative path matches this pattern set.
    #[must_use]
    pub fn test_path(&self, path: &str) -> bool {
        let mut path_test = path.trim_end_matches('/').replace('/', "\n");
        if path.ends_with('/') {
            path_test.push('/');
        }

        let mut result = false;
        for (negate, regex) in &self.regex_list {
            if regex.is_match(&path_test) {
                if *negate {
                    result = false;
                    break;
                }
                result = true;
            }
        }
        result
    }
}

fn pattern_match_as_regex_single(raw_pattern: &str) -> String {
    let mut pattern = raw_pattern.to_string();

    // Special case: `\!` literal prefix avoids negation (drop only `\`, keep `!`).
    if pattern.starts_with("\\!") {
        pattern = pattern[1..].to_string();
    }

    // Strip duplicate slashes.
    while pattern.contains("//") {
        pattern = pattern.replace("//", "/");
    }

    // Remove redundant trailing `/**/` and `/**`.
    loop {
        if pattern.ends_with("/**/") {
            let new_len = pattern.len() - 3;
            pattern.truncate(new_len);
        } else if pattern.ends_with("/**") {
            let new_len = pattern.len() - 2;
            pattern.truncate(new_len);
        } else {
            break;
        }
    }

    // Remove redundant leading `/**/` and `**/`.
    loop {
        if let Some(stripped) = pattern.strip_prefix("/**/") {
            pattern = stripped.to_string();
        } else if let Some(stripped) = pattern.strip_prefix("**/") {
            pattern = stripped.to_string();
        } else {
            break;
        }
    }

    // Collapse repeated middle `/**/**/`.
    while pattern.contains("/**/**/") {
        pattern = pattern.replace("/**/**/", "/**/");
    }

    let mut any_prefix = true;
    let mut only_directory = false;

    if pattern.starts_with('/') {
        any_prefix = false;
        pattern = pattern.trim_start_matches('/').to_string();
    }

    if pattern.ends_with('/') {
        only_directory = true;
        pattern = pattern.trim_end_matches('/').to_string();
    }

    let mut parts: Vec<String> = pattern.split('/').map(str::to_string).collect();
    let mut double_star_indices = Vec::new();

    for (i, elem) in parts.iter_mut().enumerate() {
        if elem == "**" {
            double_star_indices.push(i);
            continue;
        }
        *elem = fnmatch_to_regex_no_newline(elem);
    }

    for &i in double_star_indices.iter().rev() {
        if i > 0 && i + 1 < parts.len() {
            let prev = parts[i - 1].clone();
            let next = parts[i + 1].clone();
            parts.splice(
                (i - 1)..=(i + 1),
                [format!(r"{prev}(?:\n|\n(?s:.*)\n)?{next}")],
            );
        } else {
            parts[i] = "(?s:.*)".to_string();
        }
    }

    let mut out = parts.join("\n");

    if any_prefix {
        out = format!("(?s:.*)^{out}");
    } else {
        out = format!(r"\A{out}");
    }

    if only_directory {
        out.push_str(r"[\n/]");
    } else {
        out.push_str(r"/?\z");
    }

    out
}

/// Translate a single path-segment glob using Python `fnmatch.translate` semantics,
/// with `.` NOT matching `\n` (matching `blender_ext.py`'s `(?s:` -> `(?:` rewrite).
fn fnmatch_to_regex_no_newline(pat: &str) -> String {
    let chars: Vec<char> = pat.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    let mut out = String::from("(?:");

    while i < n {
        let c = chars[i];
        i += 1;
        match c {
            '*' => {
                while i < n && chars[i] == '*' {
                    i += 1;
                }
                out.push_str(".*");
            }
            '?' => out.push('.'),
            '[' => {
                let mut j = i;
                if j < n && chars[j] == '!' {
                    j += 1;
                }
                if j < n && chars[j] == ']' {
                    j += 1;
                }
                while j < n && chars[j] != ']' {
                    j += 1;
                }
                if j >= n {
                    out.push_str(r"\[");
                } else {
                    let mut stuff: String = chars[i..j].iter().collect();
                    let negated = if let Some(rest) = stuff.strip_prefix('!') {
                        stuff = rest.to_string();
                        true
                    } else {
                        false
                    };
                    // Escape backslashes inside character class.
                    stuff = stuff.replace('\\', r"\\");
                    // Escape leading `^` when not negated.
                    if !negated && let Some(rest) = stuff.strip_prefix('^') {
                        stuff = format!(r"\^{rest}");
                    }
                    // Escape `[` and `]` inside class (Rust regex requires escaping `[` in `[...]` to avoid set intersection syntax).
                    stuff = stuff.replace('[', r"\[").replace(']', r"\]");

                    out.push('[');
                    if negated {
                        out.push('^');
                    }
                    out.push_str(&stuff);
                    out.push(']');
                    i = j + 1;
                }
            }
            other => {
                let mut buf = [0u8; 4];
                out.push_str(&regex::escape(other.encode_utf8(&mut buf)));
            }
        }
    }

    out.push(')');
    out
}

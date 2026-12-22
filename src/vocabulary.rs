use objc2::rc::Retained;
use objc2_foundation::{
    ns_string, NSCharacterSet, NSMatchingOptions, NSMutableString, NSRange, NSRegularExpression,
    NSRegularExpressionOptions, NSString, NSUUID,
};
use std::cell::RefCell;
use std::cmp::Reverse;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const SEED: &str = "# Sotto vocabulary - how you say it = how it gets written.
# One rule per line, spoken form on the left. Case-insensitive,
# whole words only, multi-word phrases allowed. Lines starting
# with # are comments. Saved edits apply to the very next take.

clawed = Claude
clawed code = Claude Code
cloud code = Claude Code";

pub fn ensure() -> Result<PathBuf, String> {
    ensure_in(&crate::history::support_directory()?).map_err(|e| format!("vocabulary.txt: {e}"))
}

fn ensure_in(root: &Path) -> io::Result<PathBuf> {
    let path = root.join("vocabulary.txt");
    if !path.try_exists()? {
        fs::create_dir_all(root)?;
        // Publish only complete rules, and never replace a user's concurrent edit.
        let temp = root.join(format!(".vocabulary-{}", NSUUID::UUID().UUIDString()));
        let mut file = fs::File::create_new(&temp)?;
        let result = file
            .write_all(SEED.as_bytes())
            .and_then(|()| fs::hard_link(&temp, &path));
        fs::remove_file(temp)?;
        match result {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            other => other?,
        }
    }
    if !fs::metadata(&path)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(path)
}

pub fn apply(text: &str) -> Result<String, String> {
    apply_file(
        &crate::history::support_directory()?.join("vocabulary.txt"),
        text,
    )
}

type Rule = (Retained<NSRegularExpression>, Retained<NSString>);

#[derive(Default)]
struct Vocabulary {
    source: String,
    rules: Vec<Rule>,
}

fn apply_file(path: &Path, text: &str) -> Result<String, String> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(text.to_owned()),
        Err(e) => return Err(format!("vocabulary.txt: {e}")),
    };
    thread_local! {
        static CACHE: RefCell<Vocabulary> = RefCell::default();
    }
    CACHE.with_borrow_mut(|cache| {
        if cache.source != raw {
            let rules = compile(&raw)?;
            *cache = Vocabulary { source: raw, rules };
        }
        if cache.rules.is_empty() {
            return Ok(text.to_owned());
        }
        let out = NSMutableString::from_str(text);
        for (regex, template) in &cache.rules {
            regex.replaceMatchesInString_options_range_withTemplate(
                &out,
                NSMatchingOptions::empty(),
                NSRange::new(0, out.length()),
                template,
            );
        }
        Ok(out.to_string())
    })
}

fn compile(raw: &str) -> Result<Vec<Rule>, String> {
    let spaces = NSCharacterSet::whitespaceCharacterSet();
    let whitespace = |c: char| spaces.longCharacterIsMember(c as u32);
    let mut rules = Vec::new();
    for line in raw.lines() {
        let line = line.trim_matches(whitespace);
        if line.starts_with('#') {
            continue;
        }
        let Some((left, right)) = line.trim_start_matches('=').split_once('=') else {
            continue;
        };
        let spoken = left.trim_matches(whitespace);
        let written = right.trim_matches(whitespace);
        if spoken.is_empty() || written.is_empty() {
            continue;
        }
        let spoken = NSString::from_str(spoken);
        // Swift String.count orders by composed characters, not UTF-16 units.
        let mut count = 0;
        let mut offset = 0;
        let end = spoken.length();
        while offset < end {
            offset = spoken.rangeOfComposedCharacterSequenceAtIndex(offset).end();
            count += 1;
        }
        rules.push((Reverse(count), spoken, written));
    }
    rules.sort_by_key(|rule| rule.0);
    let mut compiled = Vec::with_capacity(rules.len());
    for (_, spoken, written) in rules {
        let pattern = NSMutableString::from_str(r"\b");
        pattern.appendString(&NSRegularExpression::escapedPatternForString(&spoken));
        pattern.appendString(ns_string!("\\b"));
        let regex = NSRegularExpression::regularExpressionWithPattern_options_error(
            &pattern,
            NSRegularExpressionOptions::CaseInsensitive,
        )
        .map_err(|e| format!("vocabulary.txt: {e}"))?;
        let template = NSRegularExpression::escapedTemplateForString(&NSString::from_str(written));
        compiled.push((regex, template));
    }
    Ok(compiled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_is_exclusive_and_rules_reload_with_literal_replacements() {
        let root = std::env::temp_dir().join(NSUUID::UUID().UUIDString().to_string());
        let path = root.join("vocabulary.txt");
        assert_eq!(apply_file(&path, "clawed").unwrap(), "clawed");
        assert_eq!(ensure_in(&root).unwrap(), path);
        assert_eq!(fs::read_to_string(&path).unwrap(), SEED);
        assert_eq!(
            apply_file(&path, "Clawed code, CLOUD code; declawed, clawed!").unwrap(),
            "Claude Code, Claude Code; declawed, Claude!"
        );
        let edits = " # ignored = no\na.b = $1\\x=y\ncat = dog\ndog = fox\nbad\n=\nempty = ";
        fs::write(&path, edits).unwrap();
        ensure_in(&root).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), edits);
        assert_eq!(
            apply_file(&path, "𐐀 A.B axb cat ignored empty clawed").unwrap(),
            "𐐀 $1\\x=y axb fox ignored empty clawed"
        );
        fs::remove_dir_all(root).unwrap();
    }
}

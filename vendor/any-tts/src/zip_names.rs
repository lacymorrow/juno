//! Strict zip entry-name listing (JUNO PATCH, LAC-9911).
//!
//! zip 9's `ZipArchive::file_names()` yields `Result`. Skipping the `Err`
//! entries (`filter_map(Result::ok)`) lets a damaged archive load with part of
//! its weights missing and report success. Every call site goes through
//! [`collect_entry_names`] so one bad name fails the load, and the tests below
//! pin that behaviour.

use std::fmt::Display;

/// Collect entry names, failing on the first unreadable one.
pub fn collect_entry_names<I, N, E>(names: I) -> Result<Vec<String>, String>
where
    I: IntoIterator<Item = Result<N, E>>,
    N: AsRef<str>,
    E: Display,
{
    names
        .into_iter()
        .map(|name| {
            name.map(|n| n.as_ref().to_owned())
                .map_err(|e| e.to_string())
        })
        .collect()
}

#[cfg(test)]
mod zip_names_tests {
    use super::collect_entry_names;
    use std::borrow::Cow;

    #[test]
    fn collects_every_good_name() {
        let names: Vec<Result<Cow<str>, String>> = vec![
            Ok(Cow::Borrowed("a/data.pkl")),
            Ok(Cow::Owned("a/data/0".into())),
        ];
        assert_eq!(
            collect_entry_names(names),
            Ok(vec!["a/data.pkl".to_string(), "a/data/0".to_string()])
        );
    }

    #[test]
    fn one_bad_entry_fails_the_whole_listing() {
        let names: Vec<Result<Cow<str>, String>> = vec![
            Ok(Cow::Borrowed("a/data.pkl")),
            Err("bad entry name".to_string()),
            Ok(Cow::Borrowed("a/data/0")),
        ];
        assert_eq!(
            collect_entry_names(names),
            Err("bad entry name".to_string())
        );
    }

    #[test]
    fn a_bad_entry_after_the_wanted_one_still_fails() {
        // The old filter_map/find shape would have returned data.pkl here.
        let names: Vec<Result<Cow<str>, String>> =
            vec![Ok(Cow::Borrowed("a/data.pkl")), Err("bad".to_string())];
        assert!(collect_entry_names(names).is_err());
    }
}

//! Query-string encoding for the generated parameter structs.

use std::collections::BTreeMap;

use crate::error::Error;

/// An array parameter: `explode` = one `name=value` pair per value (`a=1&a=2`), else one
/// comma-separated value (`a=1,2`).
#[allow(dead_code)] // no operation has an array query parameter today; kept for the generator
pub(crate) fn push_array(query: &mut Vec<(String, String)>, name: &str, values: &[String], explode: bool) {
    if explode {
        query.extend(values.iter().map(|v| (name.to_string(), v.clone())));
    } else if !values.is_empty() {
        query.push((name.to_string(), values.join(",")));
    }
}

/// A `deepObject` parameter: one `name[key]=value` pair per entry (`tag[order]=42`). Empty keys
/// and keys holding `[` or `]` are refused: they could address another parameter
/// (`tag[a][b]`, `tag[]`).
pub(crate) fn push_deep(
    query: &mut Vec<(String, String)>,
    name: &str,
    map: &BTreeMap<String, String>,
) -> Result<(), Error> {
    for k in map.keys() {
        if k.is_empty() || k.contains(['[', ']']) {
            return Err(Error::InvalidArgument(format!(
                "`{name}` keys must be non-empty and can't contain `[` or `]`"
            )));
        }
    }
    query.extend(map.iter().map(|(k, v)| (format!("{name}[{k}]"), v.clone())));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::build_url;
    use reqwest::Url;

    fn base() -> Url {
        Url::parse("https://app.rampsend.com/api/v1").unwrap()
    }

    fn decoded(url: &Url) -> Vec<(String, String)> {
        url.query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    #[test]
    fn arrays_are_repeated() {
        let mut q = Vec::new();
        push_array(&mut q, "status", &["sent".into(), "bounced".into()], true);
        let url = build_url(&base(), "/emails", &q).unwrap();
        assert_eq!(url.query(), Some("status=sent&status=bounced"));
        assert_eq!(url.path(), "/api/v1/emails");

        let mut q = Vec::new();
        push_array(&mut q, "ids", &["a".into(), "b,c".into()], false);
        assert_eq!(
            decoded(&build_url(&base(), "/x", &q).unwrap()),
            vec![("ids".into(), "a,b,c".into())]
        );

        let mut q = Vec::new();
        push_array(&mut q, "ids", &[], true);
        push_array(&mut q, "ids", &[], false);
        assert!(build_url(&base(), "/x", &q).unwrap().query().is_none());
    }

    #[test]
    fn deep_objects_are_name_key_pairs() {
        let mut map = BTreeMap::new();
        map.insert("order".to_string(), "a&b=c".to_string());
        map.insert("plan".to_string(), "pro".to_string());
        let mut q = vec![("limit".to_string(), "10".to_string())];
        push_deep(&mut q, "tag", &map).unwrap();
        let url = build_url(&base(), "/emails", &q).unwrap();
        assert_eq!(
            decoded(&url),
            vec![
                ("limit".into(), "10".into()),
                ("tag[order]".into(), "a&b=c".into()),
                ("tag[plan]".into(), "pro".into())
            ]
        );
        // Brackets are percent-encoded on the wire; values can't inject parameters.
        assert_eq!(url.query(), Some("limit=10&tag%5Border%5D=a%26b%3Dc&tag%5Bplan%5D=pro"));
    }

    #[test]
    fn deep_object_keys_are_checked() {
        for bad in ["", "a]", "[a", "a][b", "a[b]"] {
            let mut map = BTreeMap::new();
            map.insert(bad.to_string(), "v".to_string());
            let mut q = Vec::new();
            assert!(push_deep(&mut q, "tag", &map).is_err(), "{bad:?}");
            assert!(q.is_empty());
        }
    }
}

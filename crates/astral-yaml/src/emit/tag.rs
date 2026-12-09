use crate::parser::{TagForm, tag_uri, valid_tag};

/// How to spell an expanded [YAML tag](https://yaml.org/spec/1.2.2/#691-node-tags).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TagStyle {
    /// Use shorthand for simple local names when the default tag handles apply.
    Compact,
    /// Use verbatim notation so document tag directives cannot change the tag.
    Verbatim,
}

impl TagStyle {
    /// Return the opening delimiter, tag text and closing delimiter without allocating.
    /// The non-specific tag `!` always stands alone.
    ///
    /// # Errors
    /// Returns an error if the expanded tag is invalid.
    pub fn spelling(self, tag: &str) -> Result<[&str; 3], &'static str> {
        if tag == "!" {
            return Ok(["", tag, ""]);
        }
        if tag_uri(tag).is_none() || !valid_tag(tag, TagForm::Complete) {
            return Err("invalid YAML tag");
        }
        if self == Self::Compact
            && let Some(name) = tag.strip_prefix('!')
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Ok(["", tag, ""]);
        }
        Ok(["!<", tag, ">"])
    }
}

#[cfg(test)]
mod tests {
    use super::TagStyle;
    use test_case::test_case;

    // https://yaml.org/spec/1.2.2/#691-node-tags
    #[test_case("!", "!", "!")]
    #[test_case("!Local_2", "!Local_2", "!<!Local_2>")]
    #[test_case("!%C3%A9", "!<!%C3%A9>", "!<!%C3%A9>")]
    #[test_case("!#", "!<!#>", "!<!#>")]
    #[test_case(
        "tag:yaml.org,2002:str",
        "!<tag:yaml.org,2002:str>",
        "!<tag:yaml.org,2002:str>"
    )]
    fn tag_spelling(tag: &str, compact: &str, verbatim: &str) {
        assert_eq!(TagStyle::Compact.spelling(tag).unwrap().concat(), compact);
        assert_eq!(TagStyle::Verbatim.spelling(tag).unwrap().concat(), verbatim);
    }

    #[test_case("")]
    #[test_case("no-scheme")]
    #[test_case("!é")]
    #[test_case("!%GG")]
    #[test_case("!x> null #")]
    #[test_case("!x\n---\n")]
    fn invalid_tags(tag: &str) {
        assert_eq!(TagStyle::Compact.spelling(tag), Err("invalid YAML tag"));
    }
}

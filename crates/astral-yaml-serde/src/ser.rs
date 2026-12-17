mod serializer;
mod tag;

#[cfg(feature = "editable")]
pub(crate) use astral_yaml::emit::__private::{non_printable, requires_double_quotes};
#[cfg(feature = "editable")]
pub(crate) use serializer::{Fragment, quote_with_limit, serialize_fragment};
pub use serializer::{to_string, to_string_with_options};

#[cfg(feature = "editable")]
#[inline]
pub(crate) fn write_quoted(output: &mut String, value: &str) {
    use astral_yaml::emit::__private::FlowWrite;
    FlowWrite::<std::fmt::Error>::quote(output, value).expect("String write");
}

#[cfg(feature = "editable")]
pub(crate) const INSERTED_BYTE_LIMIT: &str = "inserted YAML exceeds input byte limit";

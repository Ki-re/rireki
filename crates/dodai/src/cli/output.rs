//! JSON that no shell can damage, and where a result goes.

use std::io::{self, Write};

use serde::Serialize;
use serde_json::Value;

use crate::error::{Error, Result};

/// JSON with every non-ASCII character escaped as `\uXXXX`.
pub fn ascii_json(value: &impl Serialize, pretty: bool) -> Result<String> {
    let json = if pretty {
        serde_json::to_string_pretty(value)
    } else {
        serde_json::to_string(value)
    }
    .map_err(|error| Error::internal(format!("cannot write the result as JSON: {error}")))?;
    // Outside its strings JSON is ASCII, so every other character is inside one.
    let mut ascii = String::with_capacity(json.len());
    for character in json.chars() {
        if character.is_ascii() {
            ascii.push(character);
        } else {
            for unit in character.encode_utf16(&mut [0; 2]) {
                ascii.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    Ok(ascii)
}

/// Writes one compact JSON value as a line and flushes it.
pub fn write_line(out: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let line = ascii_json(value, false).map_err(io::Error::other)? + "\n";
    out.write_all(line.as_bytes())?;
    out.flush()
}

/// Refuses a `--raw` field that the output does not always have as text.
pub fn check_raw(output_schema: &Value, field: &str) -> Result<()> {
    let is_text = output_schema
        .get("properties")
        .and_then(|properties| properties.get(field)?.get("type"))
        .is_some_and(|name| name == "string");
    let is_always_there = output_schema
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(|required| required.iter().any(|name| name == field));
    if is_text && is_always_there {
        return Ok(());
    }
    Err(Error::invalid_input(
        "raw",
        "`raw` must name a text field that the result always has",
    )
    .with_hint("Leave --raw out to get the whole result as JSON."))
}

/// The text of a field that `check_raw` accepted.
pub fn raw(result: &Value, field: &str) -> Result<String> {
    result
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| Error::internal(format!("the result has no text field `{field}`")))
}

/// The error for a stdout that could not be written.
pub fn write_error(error: &io::Error) -> Error {
    Error::io(format!("cannot write to stdout: {error}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn json_is_ascii_and_reads_back() {
        let value = json!({"Ω": "4.7 kΩ, 10 µF, 𝄞, \"quoted\"\n"});
        for pretty in [false, true] {
            let text = ascii_json(&value, pretty).unwrap();
            assert!(text.is_ascii(), "{text}");
            assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), value);
        }
        assert_eq!(
            ascii_json(&"Ωµ𝄞", false).unwrap(),
            r#""\u03a9\u00b5\ud834\udd1e""#
        );
    }

    #[test]
    fn raw_takes_a_text_field_that_is_always_there() {
        let schema = json!({
            "properties": {
                "content": {"type": "string"},
                "note": {"type": "string"},
                "maybe": {"type": ["string", "null"]},
                "count": {"type": "integer"},
            },
            "required": ["content", "maybe", "count"],
        });
        check_raw(&schema, "content").unwrap();
        for field in ["note", "maybe", "count", "unknown"] {
            let error = check_raw(&schema, field).unwrap_err();
            assert_eq!(error.details()["field"], "raw", "{field}");
        }
    }
}

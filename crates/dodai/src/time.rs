//! Timestamps: UTC with millisecond precision.

use std::fmt;
use std::str::FromStr;

use ::time::format_description::well_known::Rfc3339;
use ::time::{OffsetDateTime, UtcOffset};

use crate::error::{Error, Result};
use crate::string_serde;

/// A moment in UTC, written `2026-12-24T10:00:00.000Z`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(OffsetDateTime);

impl Timestamp {
    /// The clock, for the store and tests only: an operation takes the time from its transaction.
    pub fn now() -> Self {
        Self(OffsetDateTime::now_utc().truncate_to_millisecond())
    }

    /// Milliseconds since 1970-01-01T00:00:00Z.
    pub fn unix_millis(self) -> i64 {
        self.0.unix_timestamp() * 1000 + i64::from(self.0.millisecond())
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(at) = self;
        write!(
            f,
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            at.year(),
            u8::from(at.month()),
            at.day(),
            at.hour(),
            at.minute(),
            at.second(),
            at.millisecond()
        )
    }
}

impl FromStr for Timestamp {
    type Err = Error;

    /// Accepts any RFC 3339 date and time, converts it to UTC and drops what is below a millisecond.
    fn from_str(text: &str) -> Result<Self> {
        OffsetDateTime::parse(text, &Rfc3339)
            .ok()
            .and_then(|at| at.checked_to_offset(UtcOffset::UTC))
            // The offset can move the first and last day of the range outside four digits.
            .filter(|at| (0..=9999).contains(&at.year()))
            .map(|at| Self(at.truncate_to_millisecond()))
            .ok_or_else(|| {
                Error::invalid_input(
                    "timestamp",
                    "a timestamp must be an RFC 3339 date and time such as 2026-12-24T10:00:00.000Z",
                )
            })
    }
}

string_serde!(Timestamp, { "type": "string", "format": "date-time" });

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn parses_to_utc_milliseconds() {
        for (text, canonical) in [
            ("2026-12-24T10:00:00.000Z", "2026-12-24T10:00:00.000Z"),
            ("2026-12-24T10:00:00Z", "2026-12-24T10:00:00.000Z"),
            ("2026-12-24T10:00:00.5Z", "2026-12-24T10:00:00.500Z"),
            ("2026-12-24T10:00:00.1239999Z", "2026-12-24T10:00:00.123Z"),
            ("2026-12-24T01:30:00+02:00", "2026-12-23T23:30:00.000Z"),
            ("1969-12-31T23:59:59.999Z", "1969-12-31T23:59:59.999Z"),
            ("0000-01-01T00:00:00Z", "0000-01-01T00:00:00.000Z"),
        ] {
            assert_eq!(text.parse::<Timestamp>().unwrap().to_string(), canonical);
        }
    }

    #[test]
    fn equal_text_means_equal_time() {
        let at = |text: &str| text.parse::<Timestamp>().unwrap();
        assert_eq!(
            at("2026-12-24T10:00:00.1239999Z"),
            at("2026-12-24T10:00:00.123Z")
        );
    }

    #[test]
    fn rejects_other_forms() {
        for text in [
            "",
            "2026-12-24",
            "2026-12-24T10:00:00",
            "2026-02-30T10:00:00Z",
            "1766570400",
            "9999-12-31T23:59:59-01:00",
            "0000-01-01T00:00:00+01:00",
        ] {
            let error = text.parse::<Timestamp>().unwrap_err();
            assert_eq!(error.code(), ErrorCode::INVALID_INPUT, "{text}");
        }
    }

    #[test]
    fn json_is_the_canonical_string() {
        let at: Timestamp = serde_json::from_value(json!("2026-12-24T10:00:00Z")).unwrap();
        assert_eq!(json!(at), json!("2026-12-24T10:00:00.000Z"));
        assert!(serde_json::from_value::<Timestamp>(json!(1_766_570_400)).is_err());
        let schema = schemars::SchemaGenerator::default().subschema_for::<Timestamp>();
        assert_eq!(
            json!(schema),
            json!({"type": "string", "format": "date-time"})
        );
    }

    #[test]
    fn now_has_millisecond_precision() {
        let now = Timestamp::now();
        assert_eq!(now.to_string().parse::<Timestamp>().unwrap(), now);
    }

    proptest! {
        #[test]
        fn text_round_trips_and_sorts_like_time(
            a in -62_167_219_200_000_i64..253_402_300_800_000,
            b in -62_167_219_200_000_i64..253_402_300_800_000,
        ) {
            let at = |millis: i64| {
                let nanos = i128::from(millis) * 1_000_000;
                Timestamp(OffsetDateTime::from_unix_timestamp_nanos(nanos).unwrap())
            };
            let (a_time, b_time) = (at(a), at(b));
            prop_assert_eq!(a_time.unix_millis(), a);
            prop_assert_eq!(a_time.to_string().parse::<Timestamp>().unwrap(), a_time);
            prop_assert_eq!(a_time.cmp(&b_time), a_time.to_string().cmp(&b_time.to_string()));
        }
    }
}

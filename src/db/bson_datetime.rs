//! `#[serde(with = "crate::db::bson_datetime")]` adapters that store a
//! `chrono::DateTime<Utc>` as a BSON datetime, as bson 2's
//! `chrono_datetime_as_bson_datetime` helpers did. bson 3 only ships them as
//! `serde_with` adapters; these keep the stored format and the model annotations.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub fn serialize<S: Serializer>(value: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error> {
    bson::DateTime::from_chrono(*value).serialize(serializer)
}

pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<DateTime<Utc>, D::Error> {
    bson::DateTime::deserialize(deserializer).map(|value| value.to_chrono())
}

/// The same for `Option<DateTime<Utc>>`; `None` is stored as BSON null.
pub mod optional {
    use super::*;

    pub fn serialize<S: Serializer>(
        value: &Option<DateTime<Utc>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.map(bson::DateTime::from_chrono).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<DateTime<Utc>>, D::Error> {
        Option::<bson::DateTime>::deserialize(deserializer)
            .map(|value| value.map(|value| value.to_chrono()))
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Stamped {
        #[serde(with = "super")]
        at: chrono::DateTime<chrono::Utc>,
        #[serde(with = "super::optional")]
        maybe: Option<chrono::DateTime<chrono::Utc>>,
        #[serde(with = "super::optional")]
        none: Option<chrono::DateTime<chrono::Utc>>,
    }

    #[test]
    fn stores_bson_datetimes_and_round_trips() {
        let at = chrono::Utc
            .with_ymd_and_hms(2026, 12, 5, 10, 30, 0)
            .unwrap();
        let value = Stamped {
            at,
            maybe: Some(at),
            none: None,
        };

        let doc = bson::serialize_to_document(&value).unwrap();
        assert_eq!(
            doc.get("at"),
            Some(&bson::Bson::DateTime(bson::DateTime::from_chrono(at)))
        );
        assert_eq!(
            doc.get("maybe"),
            Some(&bson::Bson::DateTime(bson::DateTime::from_chrono(at)))
        );
        assert_eq!(doc.get("none"), Some(&bson::Bson::Null));

        assert_eq!(
            bson::deserialize_from_document::<Stamped>(doc).unwrap(),
            value
        );
    }
}
